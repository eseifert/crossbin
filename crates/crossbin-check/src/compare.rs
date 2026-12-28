// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Finds what got worse from one release to the next.

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
};

use serde::Serialize;

use crate::{
    Binary, Checked, Dlls, Facts, Format, Needs, Options, Report, Severity, Version, distributions,
    judge, linux, macos,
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
    /// The file in the new release that needs more than before.
    pub path: PathBuf,
    /// [`Severity::Info`] if the options allow it.
    pub severity: Severity,
    /// The rule that tells what to do about it, see [`explain`](crate::explain).
    pub rule: &'static str,
    /// The architecture concerned.
    pub arch: String,
    /// One sentence for people.
    pub message: String,
    /// The version that was enough for the old release, if it needed any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old: Option<Version>,
    /// The version that the new release needs.
    pub new: Version,
}

/// Compares two releases, each of them a file, a package or a directory, as in
/// [`check_all`](crate::check_all). Packages are recognised by their names, even if
/// these contain versions.
///
/// The versions in the options are those that may be needed. Everything above that
/// is an error if the old release did with less.
pub fn compare(old: &Path, new: &Path, options: &Options) -> Comparison {
    let old = Release::read(old, options);
    let new = Release::read(new, options);
    let (pairs, gone, added) = similar::pairs(&old.names(), &new.names());
    let mut changes = Vec::new();
    for (before, after) in &pairs {
        let (before, after) = (&old.parts[*before], &new.parts[*after]);
        let mut known = HashSet::new();
        let (needed, needs) = (old.needs(before), new.needs(after));
        for rise in rises(&needed, &needs, options) {
            known.insert((rise.arch, rise.kind));
            changes.push(rise.into_change(&new.checked.reports, None));
        }
        // Something else in the package can already have needed a newer system, such
        // as a plugin that not everybody uses. So each program counts, too.
        for (a, b) in same_programs(&before.programs, &after.programs) {
            let (a, b) = (&before.programs[a], &after.programs[b]);
            for rise in rises(&a.needs, &b.needs, options) {
                if !known.contains(&(rise.arch, rise.kind)) {
                    changes.push(rise.into_change(&new.checked.reports, Some(b.file)));
                }
            }
        }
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
            rule,
            arch: self.arch.to_owned(),
            message,
            old: self.old,
            new: self.new,
        }
    }
}
