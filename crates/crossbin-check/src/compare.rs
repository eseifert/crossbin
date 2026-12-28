// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Finds what got worse from one release to the next.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use serde::Serialize;

use crate::{
    Checked, Format, Options, Report, Severity, Version, distributions, judge, linux, macos,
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
    /// The file that causes it, in the new release.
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
        find_rises(
            &old.needs(before),
            &new.needs(after),
            options,
            |file, rise| {
                changes.push(rise.into_change(&new.checked.reports[file]));
            },
        );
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
        let parts = parts.into_iter().map(|(part, files)| {
            let name = part.strip_prefix(path).unwrap_or(&part);
            Part {
                name: name.to_string_lossy().replace('\\', "/"),
                path: part,
                files,
            }
        });
        Self {
            parts: parts.collect(),
            checked: Checked {
                reports: judge(&packages, options),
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Kind {
    Windows,
    MacOs,
    Glibc,
    Gcc,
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
        for needs in &report.needs {
            let arch = needs.arch.as_ref().or(report.identity.arches.first());
            let Some(arch) = arch else {
                continue;
            };
            self.systems.insert((report.identity.format, arch.clone()));
            for (kind, version) in [
                (Kind::Windows, needs.windows),
                (Kind::MacOs, needs.macos),
                (Kind::Glibc, needs.glibc),
                (Kind::Gcc, needs.gcc.map(|gcc| Version::new(gcc, 0, 0))),
            ] {
                let Some(version) = version else {
                    continue;
                };
                let known = self.versions.entry((arch.clone(), kind));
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
    /// The version that may be needed, if there is one.
    limit: Option<Version>,
}

fn find_rises(
    old: &Highest,
    new: &Highest,
    options: &Options,
    mut found: impl FnMut(usize, Rise<'_>),
) {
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
        let rise = Rise {
            arch,
            kind: *kind,
            old: before,
            new: *version,
            limit,
        };
        found(*file, rise);
    }
}

impl Rise<'_> {
    fn into_change(self, report: &Report) -> Change {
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
        let allowed = self.limit.filter(|limit| self.new <= *limit);
        if let Some(limit) = allowed {
            message += &format!("; up to {} is allowed", show(limit));
        }
        Change {
            path: report.path.clone(),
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
