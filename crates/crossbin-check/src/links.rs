// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Follows the links between the files of a package.

use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    path::Path,
};

use crate::{Binary, Dlls, Facts, Role, linux::Libraries, macos::Dylibs, package::Package};

/// The number of a file, and one of its architectures.
pub(crate) type Node<'a> = (usize, &'a str);

/// The files that can be the libraries of others.
pub(crate) struct Shipped<'a> {
    pub dlls: Dlls<'a>,
    pub dylibs: Dylibs<'a>,
    pub libraries: Libraries<'a>,
}

impl<'a> Shipped<'a> {
    pub fn of(package: &'a Package) -> Self {
        Self {
            dlls: Dlls::of(package),
            dylibs: Dylibs::of(package),
            libraries: Libraries::of(package),
        }
    }
}

/// Calls `found` with each file and a library of the package without which it does
/// not start. `first` is the number of the first file. What a file loads later, such
/// as a plugin, is not there.
pub(crate) fn each<'a>(
    package: &'a Package,
    shipped: &Shipped<'a>,
    first: usize,
    mut found: impl FnMut(Node<'a>, Node<'a>),
) {
    /// More files with the same name only make hostile packages slow.
    const MOST: usize = 16;
    let numbers = package.binaries.iter().zip(first..);
    let numbers: HashMap<&Path, usize> = numbers.map(|(file, n)| (&*file.path, n)).collect();
    for (binary, user) in package.binaries.iter().zip(first..) {
        let mut add = |arch: &'a str, library: &Binary| {
            if let Some(library) = numbers.get(&*library.path) {
                found((user, arch), (*library, arch));
            }
        };
        let arch = binary.identity.arches.first().map_or("", String::as_str);
        match &binary.facts {
            Facts::Windows(facts) => {
                for dll in facts.linked() {
                    let files = shipped.dlls.find(dll, binary, facts.program);
                    let files = files.into_iter().flatten().take(MOST);
                    files.for_each(|file| add(arch, file));
                }
            }
            Facts::MacOs(slices) => {
                for (arch, facts) in slices {
                    for path in facts.linked() {
                        let files = shipped.dylibs.linked(path, arch).take(MOST);
                        files.for_each(|file| add(arch, file));
                    }
                }
            }
            Facts::Linux(facts) => {
                for name in &facts.needed {
                    let files = shipped.libraries.files(name, binary).take(MOST);
                    files.for_each(|file| add(arch, file));
                }
            }
        }
    }
}

/// What each file of a package is there for.
pub(crate) fn roles<'a>(package: &'a Package, shipped: &Shipped<'a>) -> Vec<Role> {
    let files = &package.binaries;
    let mut links: HashMap<Node<'a>, Vec<Node<'a>>> = HashMap::new();
    each(package, shipped, 0, |user, library| {
        links.entry(user).or_default().push(library);
    });
    let programs = files
        .iter()
        .enumerate()
        .filter(|(_, file)| file.is_program());
    let formats = |of_pyinstaller: bool| -> BTreeSet<_> {
        let programs = programs.clone().map(|(_, file)| file);
        let programs = programs.filter(|file| file.folder.is_some() == of_pyinstaller);
        programs.map(|file| file.identity.format).collect()
    };
    // Those of PyInstaller load Python, which then loads the others, without any links.
    let formats = &formats(false) - &formats(true);
    let mut roles: Vec<Role> = (files.iter())
        .map(|file| match file {
            file if file.is_program() => Role::Program,
            file if formats.contains(&file.identity.format) => Role::Unlinked,
            _ => Role::Library,
        })
        .collect();
    let starts = |index: usize| {
        let arches = files.get(index).map(|file| file.identity.arches.iter());
        let arches = arches.into_iter().flatten();
        arches.map(move |arch| (index, arch.as_str()))
    };
    let path = |index: usize| files.get(index).map(|file| file.path.clone());
    // All programs at once, so that each library is visited once, and it is certain
    // which ones are linked at all.
    let programs: Vec<usize> = programs.map(|(index, _)| index).collect();
    let mut unlimited = usize::MAX;
    let all = programs.iter().copied().flat_map(starts);
    follow(&links, all, &mut unlimited, |user, library| {
        if let Some(role @ Role::Unlinked) = roles.get_mut(library) {
            let is_program = programs.binary_search(&user).is_ok();
            *role = Role::Linked {
                programs: Vec::new(),
                more: false,
                through: path(user).filter(|_| !is_program),
            };
        }
    });
    // Then one by one, to name them.
    let mut steps = MOST_STEPS;
    for program in programs {
        follow(&links, starts(program), &mut steps, |_, library| {
            let Some(Role::Linked { programs, more, .. }) = roles.get_mut(library) else {
                return;
            };
            if programs.len() >= MOST_PROGRAMS {
                *more = true;
            } else if let Some(path) = path(program)
                && programs.last() != Some(&path)
            {
                programs.push(path);
            }
        });
    }
    if steps == 0 {
        for role in &mut roles {
            if let Role::Linked { more, .. } = role {
                *more = true;
            }
        }
    }
    roles
}

/// Nobody reads more names than that.
const MOST_PROGRAMS: usize = 100;

/// Real packages need some thousands. A hostile one could take hours.
const MOST_STEPS: usize = 5_000_000;

/// Calls `found` with each file that is linked from `starts`, directly or through
/// others, and before it the file that links it. Ends after so many `steps`.
fn follow<'a>(
    links: &HashMap<Node<'a>, Vec<Node<'a>>>,
    starts: impl Iterator<Item = Node<'a>>,
    steps: &mut usize,
    mut found: impl FnMut(usize, usize),
) {
    let mut open: VecDeque<Node<'a>> = starts.collect();
    let mut known: HashSet<Node<'a>> = open.iter().copied().collect();
    while let Some(user) = open.pop_front() {
        for library in links.get(&user).into_iter().flatten() {
            if *steps == 0 {
                return;
            }
            *steps -= 1;
            if known.insert(*library) {
                open.push_back(*library);
                found(user.0, library.0);
            }
        }
    }
}
