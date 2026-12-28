// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Finds what got worse from one release to the next.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    slice,
};

use serde::Serialize;

use crate::{
    Binary, Checked, Dlls, Facts, Finding, Format, Needs, Options, Report, Severity, Version,
    distributions, judge, linux, macos,
    package::{self, Found, Package},
    similar, windows,
};

/// The result of [`compare`].
#[derive(Debug, Default)]
pub struct Comparison {
    /// What [`check_all`](crate::check_all) says about the old release.
    pub old: Checked,
    /// What it says about the new one.
    pub new: Checked,
    /// Which packages were compared with each other.
    pub pairs: Vec<Pair>,
    /// What got worse, the worst first.
    pub changes: Vec<Change>,
}

impl Comparison {
    /// The packages of the old release that the new one does not have. If their names
    /// changed a lot, they may only not be recognised.
    pub fn gone(&self) -> impl Iterator<Item = &Path> {
        let gone = self.pairs.iter().filter(|pair| pair.new.is_none());
        gone.filter_map(|pair| pair.old.as_deref())
    }
}

/// A package in both releases, or in one of them. Loose files count as packages, too:
/// each program, and each directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Pair {
    /// `None` if the package is new.
    pub old: Option<PathBuf>,
    /// `None` if the package is gone.
    pub new: Option<PathBuf>,
}

/// Something that got worse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Change {
    /// The file in the new release that needs more than before, or has the problem.
    /// If something is missing, it is the package.
    pub path: PathBuf,
    /// [`Severity::Info`] if it needs a newer version that the options allow.
    pub severity: Severity,
    /// The rule that tells what to do about it, see [`explain`](crate::explain).
    /// `None` if the package has nothing for a system any more.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rule: Option<&'static str>,
    /// The architecture concerned.
    pub arch: String,
    /// One sentence for people.
    pub message: String,
    /// The version that was enough for the old release, if it needed any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old: Option<Version>,
    /// The version that the new release needs, if this is about a version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new: Option<Version>,
}

/// Compares two releases, each of them a file, a package or a directory, as in
/// [`check_all`](crate::check_all). Packages are recognised by their names, even if
/// these contain versions.
///
/// The versions in the options are those that may be needed. Everything above that
/// is an error if the old release did with less. Other problems are those that
/// [`check_all`](crate::check_all) finds in the new release only.
pub fn compare(old: &Path, new: &Path, options: &Options) -> Comparison {
    let old = Release::read(old, options);
    let new = Release::read(new, options);
    let (pairs, gone, added) = similar::pairs(&old.names(), &new.names());
    let new_offers: Vec<Offer> = (added.iter())
        .flat_map(|index| new.offers(&new.parts[*index]))
        .collect();
    let mut changes = Vec::new();
    for (before, after) in &pairs {
        let (before, after) = (&old.parts[*before], &new.parts[*after]);
        let mut known = HashSet::new();
        let (needed, needs) = (old.needs(before), new.needs(after));
        let mut errors = HashSet::new();
        for rise in rises(&needed, &needs, options) {
            let kind = rise.kind;
            known.insert((rise.arch, kind));
            let change = rise.into_change(&new.checked.reports, None);
            if change.severity == Severity::Error {
                errors.insert(kind);
            }
            changes.push(change);
        }
        // Something else in the package can already have needed a newer system, such
        // as a plugin that not everybody uses. So each program counts, too.
        for (a, b) in same_programs(&before.programs, &after.programs) {
            let (a, b) = (&before.programs[a], &after.programs[b]);
            for rise in rises(&a.needs, &b.needs, options) {
                if known.contains(&(rise.arch, rise.kind)) {
                    continue;
                }
                let kind = rise.kind;
                let change = rise.into_change(&new.checked.reports, Some(b.file));
                if change.severity == Severity::Error {
                    errors.insert(kind);
                }
                changes.push(change);
            }
        }
        let problems = new_problems(old.reports(before), new.reports(after), &needed.systems);
        let problems = problems.into_iter().filter(|(problem, _)| match problem {
            Problem::Version(kind) => !errors.contains(kind),
            _ => true,
        });
        changes.extend(problems.map(|(_, change)| change));
        changes.extend(lost_systems(
            &old.offers(before),
            &new.offers(after),
            &new_offers,
            &after.path,
        ));
    }
    changes.sort_by_key(|change| change.severity);
    let path = |release: &Release, index: usize| Some(release.parts[index].path.clone());
    let both = pairs.iter().map(|(before, after)| Pair {
        old: path(&old, *before),
        new: path(&new, *after),
    });
    let gone = gone.iter().map(|index| Pair {
        old: path(&old, *index),
        new: None,
    });
    let added = added.iter().map(|index| Pair {
        old: None,
        new: path(&new, *index),
    });
    let pairs = both.chain(gone).chain(added).collect();
    Comparison {
        pairs,
        changes,
        old: old.checked,
        new: new.checked,
    }
}

struct Release {
    checked: Checked,
    parts: Vec<Part>,
}

/// What gets compared as a whole, because users get it as a whole.
struct Part {
    path: PathBuf,
    /// The path inside the release.
    name: String,
    /// Which of the reports belong to it.
    files: Vec<usize>,
    programs: Vec<Program>,
}

struct Program {
    /// Its report.
    file: usize,
    /// The path inside the package.
    name: String,
    /// What it needs, along with the libraries of the package that it links.
    needs: Highest,
}

impl Release {
    fn read(path: &Path, options: &Options) -> Self {
        let Found {
            packages,
            failures,
            unopened,
        } = package::find(path);
        let mut parts: BTreeMap<PathBuf, Vec<usize>> = BTreeMap::new();
        let owners = packages.iter().flat_map(|package| {
            let binaries = package.binaries.iter();
            binaries.map(move |binary| (package, binary))
        });
        let roots = packages.iter().filter(|package| package.name.is_some());
        let roots: BTreeSet<&Path> = roots.filter_map(|p| p.root.as_deref()).collect();
        for (index, (package, binary)) in owners.enumerate() {
            let program = binary.is_program();
            let part = part_of(&binary.path, program, package, &roots);
            parts.entry(part).or_default().push(index);
        }
        let reports = judge(&packages, options);
        let mut programs = needs_of_programs(&packages, &reports);
        let inside = |path: &Path, root: &Path| {
            let inside = path.strip_prefix(root).unwrap_or(path);
            inside.to_string_lossy().replace('\\', "/")
        };
        let parts = parts.into_iter().map(|(part, files)| Part {
            name: inside(&part, path),
            programs: (files.iter())
                .filter_map(|file| {
                    Some(Program {
                        file: *file,
                        name: inside(&reports[*file].path, &part),
                        needs: programs.remove(file)?,
                    })
                })
                .collect(),
            path: part,
            files,
        });
        Self {
            parts: parts.collect(),
            checked: Checked {
                reports,
                failures,
                unopened,
            },
        }
    }

    fn names(&self) -> Vec<similar::Named> {
        let part = |part: &Part| similar::Named {
            name: part.name.clone(),
            systems: (part.files.iter())
                .map(|file| &self.checked.reports[*file].identity)
                .flat_map(|file| file.arches.iter().map(|arch| (file.format, arch.clone())))
                .collect(),
        };
        self.parts.iter().map(part).collect()
    }

    fn reports(&self, part: &Part) -> impl Iterator<Item = &Report> {
        part.files.iter().map(|file| &self.checked.reports[*file])
    }

    /// What a package has for each system. Only programs count, if there are some.
    fn offers(&self, part: &Part) -> Vec<Offer> {
        let mut all = Highest::default();
        for report in self.reports(part) {
            all.add(0, report);
        }
        let formats: BTreeSet<Format> = all.systems.iter().map(|system| system.0).collect();
        let offer = |format| {
            let arches = |systems: &BTreeSet<(Format, String)>| -> BTreeSet<String> {
                let own = systems.iter().filter(|system| system.0 == format);
                own.map(|system| system.1.clone()).collect()
            };
            let programs = part.programs.iter().map(|program| &program.needs.systems);
            let mut files: Vec<_> = programs.map(arches).filter(|a| !a.is_empty()).collect();
            let programs = !files.is_empty();
            if !programs {
                let libraries = self.reports(part).map(|report| {
                    let mut own = Highest::default();
                    own.add(0, report);
                    arches(&own.systems)
                });
                files = libraries.filter(|arches| !arches.is_empty()).collect();
            }
            Offer {
                format,
                programs,
                files,
            }
        };
        formats.into_iter().map(offer).collect()
    }

    fn needs(&self, part: &Part) -> Highest {
        let mut highest = Highest::default();
        for file in &part.files {
            highest.add(*file, &self.checked.reports[*file]);
        }
        highest
    }
}

/// The outermost package that a file is in. Of loose files, each program stands for
/// itself, because releases often consist of programs for several systems.
/// Libraries belong to the directory that they came in.
fn part_of(path: &Path, program: bool, package: &Package, roots: &BTreeSet<&Path>) -> PathBuf {
    let outermost = (path.ancestors()).filter(|dir| roots.contains(dir)).last();
    if let Some(package) = outermost {
        return package.to_owned();
    }
    let Some(root) = &package.root else {
        return path.to_owned();
    };
    let mut inside = path.strip_prefix(root).unwrap_or(path).components();
    match (inside.next(), inside.next()) {
        (Some(dir), Some(_)) => root.join(dir),
        _ if program => path.to_owned(),
        _ => root.clone(),
    }
}

/// What a package has for one system.
struct Offer {
    format: Format,
    /// Whether these are programs, and not only libraries.
    programs: bool,
    /// The architectures of each file.
    files: Vec<BTreeSet<String>>,
}

impl Offer {
    fn has(&self, format: Format, arch: &str) -> bool {
        self.format == format && self.files.iter().any(|file| file.contains(arch))
    }

    /// Whether computers with this processor can run programs for another one.
    fn runs_on(&self, format: Format, arch: &str) -> bool {
        let others: &[&str] = match (format, arch) {
            (Format::Pe, "arm64") => &["x86_64", "i386"],
            (Format::Pe, "x86_64") => &["i386"],
            (Format::MachO, "arm64") => &["x86_64"],
            _ => &[],
        };
        self.programs && others.iter().any(|other| self.has(format, other))
    }
}

/// Systems and processors for which a package has nothing any more. `added` is what
/// the new packages have, `path` the package.
fn lost_systems(old: &[Offer], new: &[Offer], added: &[Offer], path: &Path) -> Vec<Change> {
    let mut lost = Vec::new();
    for offer in old {
        let format = offer.format;
        for arch in offer.files.iter().flatten().collect::<BTreeSet<_>>() {
            if new.iter().any(|offer| offer.has(format, arch)) {
                continue;
            }
            // It may have been a helper, or something that only some users need.
            let is_certain = old.len() == 1
                && offer.files.iter().all(|file| file.contains(arch))
                && !new.iter().any(|offer| offer.runs_on(format, arch))
                && !added.iter().any(|offer| offer.has(format, arch));
            let what = if offer.programs { "program" } else { "library" };
            let system = match format {
                Format::Pe => "Windows",
                Format::MachO => "macOS",
                Format::Elf => "Linux",
            };
            lost.push(Change {
                path: path.to_owned(),
                severity: if is_certain {
                    Severity::Error
                } else {
                    Severity::Warning
                },
                rule: None,
                arch: arch.clone(),
                message: format!("has no {what} for {system} on {arch} any more"),
                old: None,
                new: None,
            });
        }
    }
    lost
}

/// What makes a finding the same as one of the old release.
#[derive(Clone, PartialEq, Eq, Hash)]
enum Problem {
    /// The file needs a version that is too new. Whether it got worse is up to the
    /// versions, see [`rises`]. Apart from them, a package can promise something
    /// that it did not promise before, for example in the name of a wheel.
    Version(Kind),
    /// Users install all of these files at once, or none.
    Runtime(&'static str),
    Other(&'static str, String),
}

impl Problem {
    fn of(finding: &Finding) -> Option<Self> {
        let rule = finding.rule;
        Some(match (rule, finding.severity) {
            (_, Severity::Info) => return None,
            // The systems with the glibc that it needs may have it, see `rises`.
            ("linux-libstdcxx-too-new", _) => return None,
            // These guess whether the version is intended. The old release tells it.
            ("mac-min-version", Severity::Warning) => return None,
            ("win-api-too-new" | "win-subsystem-version", Severity::Error) => {
                Self::Version(Kind::Windows)
            }
            ("mac-min-version" | "mac-api-too-new", Severity::Error) => Self::Version(Kind::MacOs),
            ("linux-glibc-too-new", Severity::Error) => Self::Version(Kind::Glibc),
            ("win-vc-runtime" | "win-mingw-runtime" | "win-debug-runtime", _) => {
                Self::Runtime(rule)
            }
            _ => Self::Other(rule, subject(&finding.message)),
        })
    }
}

/// The part of a message that says what is wrong, not why. Numbers and hashes in the
/// names of files change with each release, so they are left out.
fn subject(message: &str) -> String {
    let ends = [": ", "; "].iter().filter_map(|mark| message.find(mark));
    let message = &message[..ends.min().unwrap_or(message.len())];
    let mut out = String::with_capacity(message.len());
    for word in message.split_inclusive(|c: char| !c.is_ascii_alphanumeric()) {
        let end = word.trim_end_matches(|c: char| !c.is_ascii_alphanumeric());
        let is_hash = end.len() >= 8
            && end.bytes().all(|c| c.is_ascii_hexdigit())
            && end.bytes().any(|c| c.is_ascii_digit());
        if is_hash {
            out.push('#');
            out.push_str(&word[end.len()..]);
        } else if out.ends_with(".so.") {
            // On Linux, another number here is another library.
            out.push_str(word);
        } else {
            for c in word.chars() {
                if !c.is_ascii_digit() {
                    out.push(c);
                } else if out.ends_with("#.") {
                    out.pop();
                } else if !out.ends_with('#') {
                    out.push('#');
                }
            }
        }
    }
    out
}

/// Errors and warnings that the old release did not have, or had only as warnings.
/// `systems` are those of the old release. For others, nothing can have got worse.
fn new_problems<'a>(
    old: impl Iterator<Item = &'a Report>,
    new: impl Iterator<Item = &'a Report>,
    systems: &BTreeSet<(Format, String)>,
) -> Vec<(Problem, Change)> {
    let mut before: HashMap<Problem, Severity> = HashMap::new();
    for finding in old.flat_map(|report| &report.findings) {
        if let Some(problem) = Problem::of(finding) {
            let known = before.entry(problem).or_insert(finding.severity);
            *known = finding.severity.min(*known);
        }
    }
    let mut found = Vec::new();
    for report in new {
        let mut known = HashSet::new();
        for finding in &report.findings {
            let arches = (finding.arch.as_ref()).map_or(&*report.identity.arches, slice::from_ref);
            let arch = arches.iter().find(|arch| {
                let system = (report.identity.format, (*arch).clone());
                systems.contains(&system)
            });
            let (Some(arch), Some(problem)) = (arch, Problem::of(finding)) else {
                continue;
            };
            let is_worse = (before.get(&problem)).is_none_or(|before| finding.severity < *before);
            // Findings are sorted, so the first one is the worst.
            if is_worse && known.insert(problem.clone()) {
                let change = Change {
                    path: report.path.clone(),
                    severity: finding.severity,
                    rule: Some(finding.rule),
                    arch: arch.clone(),
                    message: finding.message.clone(),
                    old: None,
                    new: None,
                };
                found.push((problem, change));
            }
        }
    }
    found
}

/// Programs with the same place in the package, or else with the same name.
fn same_programs(old: &[Program], new: &[Program]) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut gone = (0..old.len()).collect();
    let mut added = (0..new.len()).collect();
    let name = |of_old: bool, index: usize| {
        let all = if of_old { old } else { new };
        similar::without_versions(&all[index].name)
    };
    similar::take(&mut found, &mut gone, &mut added, name);
    similar::take(&mut found, &mut gone, &mut added, |of_old, index| {
        let name = name(of_old, index);
        name.rsplit('/').next().map(str::to_owned)
    });
    found.sort_unstable();
    found
}

/// The report of a file, and one of its architectures.
type Node<'a> = (usize, &'a str);

/// What each program needs, along with the libraries of the package that it links,
/// those that these link, and so on.
fn needs_of_programs(packages: &[Package], reports: &[Report]) -> HashMap<usize, Highest> {
    let mut programs: HashMap<usize, Highest> = HashMap::new();
    let mut users: HashMap<Node<'_>, Vec<Node<'_>>> = HashMap::new();
    let mut first = 0;
    for package in packages {
        for (index, binary) in package.binaries.iter().enumerate() {
            if binary.is_program() {
                programs.insert(first + index, Highest::default());
            }
        }
        add_users(package, first, &mut users);
        first += package.binaries.len();
    }
    for kind in Kind::ALL {
        let mut own: Vec<(Version, Node<'_>)> = Vec::new();
        for (index, report) in reports.iter().enumerate() {
            for (arch, needs) in needs_by_arch(report) {
                own.extend(kind.of(needs).map(|version| (version, (index, arch))));
                if let Some(program) = programs.get_mut(&index) {
                    let system = (report.identity.format, arch.to_owned());
                    program.systems.insert(system);
                }
            }
        }
        // From the newest version on, whoever is reached first needs that one. So
        // each file is only visited once, even if libraries need each other.
        own.sort_by_key(|(version, (index, _))| (Reverse(*version), *index));
        let mut known: HashSet<Node<'_>> = HashSet::new();
        for (version, node) in own {
            let mut open = vec![node];
            while let Some(user) = open.pop() {
                if !known.insert(user) {
                    continue;
                }
                if let Some(program) = programs.get_mut(&user.0) {
                    let key = (user.1.to_owned(), kind);
                    program.versions.insert(key, (version, node.0));
                }
                open.extend(users.get(&user).into_iter().flatten());
            }
        }
    }
    programs
}

/// Notes who links the libraries of a package. `first` is the report of its first
/// file.
fn add_users<'a>(package: &'a Package, first: usize, users: &mut HashMap<Node<'a>, Vec<Node<'a>>>) {
    /// More files with the same name only make hostile packages slow.
    const MOST: usize = 16;
    let paths = package.binaries.iter().zip(first..);
    let paths: HashMap<&Path, usize> = paths.map(|(file, index)| (&*file.path, index)).collect();
    let dlls = Dlls::of(package);
    let dylibs = macos::Dylibs::of(package);
    let libraries = linux::Libraries::of(package);
    for (binary, user) in package.binaries.iter().zip(first..) {
        let mut add = |arch: &'a str, library: &Binary| {
            if let Some(library) = paths.get(&*library.path) {
                let users = users.entry((*library, arch)).or_default();
                users.push((user, arch));
            }
        };
        let arch = binary.identity.arches.first().map_or("", String::as_str);
        match &binary.facts {
            Facts::Windows(facts) => {
                for dll in facts.linked() {
                    let files = dlls.find(dll, binary, facts.program);
                    let files = files.into_iter().flatten().take(MOST);
                    files.for_each(|file| add(arch, file));
                }
            }
            Facts::MacOs(slices) => {
                for (arch, facts) in slices {
                    for path in facts.linked() {
                        let files = dylibs.find(path, arch).take(MOST);
                        files.for_each(|file| add(arch, file));
                    }
                }
            }
            Facts::Linux(facts) => {
                for name in &facts.needed {
                    let files = libraries.files(name, binary).take(MOST);
                    files.for_each(|file| add(arch, file));
                }
            }
        }
    }
}

fn needs_by_arch(report: &Report) -> impl Iterator<Item = (&str, &Needs)> {
    report.needs.iter().filter_map(|needs| {
        let arch = needs.arch.as_ref().or(report.identity.arches.first())?;
        Some((arch.as_str(), needs))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Kind {
    Windows,
    MacOs,
    Glibc,
    Gcc,
}

impl Kind {
    const ALL: [Self; 4] = [Self::Windows, Self::MacOs, Self::Glibc, Self::Gcc];

    fn of(self, needs: &Needs) -> Option<Version> {
        match self {
            Self::Windows => needs.windows,
            Self::MacOs => needs.macos,
            Self::Glibc => needs.glibc,
            Self::Gcc => needs.gcc.map(|gcc| Version::new(gcc, 0, 0)),
        }
    }
}

/// The newest version of everything that some files need, with the first file that
/// needs it.
#[derive(Default)]
struct Highest {
    versions: BTreeMap<(String, Kind), (Version, usize)>,
    systems: BTreeSet<(Format, String)>,
}

impl Highest {
    fn add(&mut self, file: usize, report: &Report) {
        for (arch, needs) in needs_by_arch(report) {
            let system = (report.identity.format, arch.to_owned());
            self.systems.insert(system);
            for kind in Kind::ALL {
                let Some(version) = kind.of(needs) else {
                    continue;
                };
                let known = self.versions.entry((arch.to_owned(), kind));
                let known = known.or_insert((version, file));
                if version > known.0 {
                    *known = (version, file);
                }
            }
        }
    }

    fn get(&self, arch: &str, kind: Kind) -> Option<Version> {
        Some(self.versions.get(&(arch.to_owned(), kind))?.0)
    }
}

struct Rise<'a> {
    arch: &'a str,
    kind: Kind,
    old: Option<Version>,
    new: Version,
    /// The report of the file that needs it.
    file: usize,
    /// The version that may be needed, if there is one.
    limit: Option<Version>,
}

fn rises<'a>(old: &Highest, new: &'a Highest, options: &Options) -> Vec<Rise<'a>> {
    let mut found = Vec::new();
    for ((arch, kind), (version, file)) in &new.versions {
        let before = old.get(arch, *kind);
        if before.is_some_and(|before| before >= *version) {
            continue;
        }
        if before.is_none() {
            // Without files for that system, there is nothing to compare with.
            let has_system = old.systems.contains(&(Format::Elf, arch.clone()));
            if *kind != Kind::Glibc || !has_system {
                continue;
            }
        }
        let glibc = options.min_glibc.unwrap_or(Options::OLDEST_GLIBC);
        let glibc = linux::possible(glibc, arch);
        let limit = match kind {
            Kind::Windows => Some(windows::comparable(options.min_windows)),
            Kind::MacOs => options.min_macos.map(|v| macos::possible(v, arch)),
            Kind::Glibc => Some(glibc),
            Kind::Gcc => {
                let gcc = |glibc| Version::new(distributions::usual_gcc(glibc), 0, 0);
                // Whoever has that glibc also has the C++ library, so one line is
                // enough. Systems without glibc have their own.
                let needed = new.get(arch, Kind::Glibc);
                if needed.is_none_or(|needed| gcc(needed) >= *version) {
                    continue;
                }
                Some(gcc(glibc))
            }
        };
        found.push(Rise {
            arch,
            kind: *kind,
            old: before,
            new: *version,
            file: *file,
            limit,
        });
    }
    found
}

impl Rise<'_> {
    /// `program` is the report of the program that is concerned. Without it, this is
    /// about the file that needs the version.
    fn into_change(self, reports: &[Report], program: Option<usize>) -> Change {
        let (rule, name) = match self.kind {
            Kind::Windows => ("win-api-too-new", "Windows "),
            Kind::MacOs => ("mac-min-version", "macOS "),
            Kind::Glibc => ("linux-glibc-too-new", "glibc "),
            Kind::Gcc => ("linux-libstdcxx-too-new", "the C++ library of GCC "),
        };
        let show = |version: Version| match self.kind {
            Kind::Gcc => version.major.to_string(),
            _ => version.to_string(),
        };
        let mut message = format!("needs {name}{}", show(self.new));
        message += &match self.old {
            Some(old) => format!(", up from {}", show(old)),
            None => ", which it did not need before".to_owned(),
        };
        let cause = &reports[self.file].path;
        if program.is_some_and(|program| program != self.file)
            && let Some(name) = cause.file_name()
        {
            message += &format!(", because of {}", name.to_string_lossy());
        }
        let allowed = self.limit.filter(|limit| self.new <= *limit);
        if let Some(limit) = allowed {
            message += &format!("; up to {} is allowed", show(limit));
        }
        Change {
            path: program.map_or(cause, |file| &reports[file].path).clone(),
            severity: match allowed {
                Some(_) => Severity::Info,
                None => Severity::Error,
            },
            rule: Some(rule),
            arch: self.arch.to_owned(),
            message,
            old: self.old,
            new: Some(self.new),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_problems_with_other_versions() {
        let same = |a: &str, b: &str| subject(a) == subject(b);
        assert!(same(
            "needs libgallium-25.2.8-0ubuntu0.24.04.5.so: neither in the package nor known",
            "needs libgallium-25.2.10-0ubuntu0.24.04.2.so: another reason",
        ));
        assert!(same(
            "needs /opt/homebrew/Cellar/xz/5.4.1/lib/liblzma.5.dylib: only there",
            "needs /opt/homebrew/Cellar/xz/5.8/lib/liblzma.5.dylib: only there",
        ));
        assert!(same(
            "needs libz-1f2e3d4c.dll: a",
            "needs libz-aabbcc00.dll: a"
        ));
        assert!(same(
            "was changed after it was signed; some Macs stop such code",
            "was changed after it was signed; all Macs stop such code",
        ));
        assert!(!same("needs liba.dll: missing", "needs libb.dll: missing"));
        // Whoever has one of them does not need to have the other.
        assert!(!same("needs libssl.so.1.1: a", "needs libssl.so.3: a"));
    }
}
