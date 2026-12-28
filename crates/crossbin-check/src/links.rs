// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Follows the links between the files of a package.

use std::{collections::HashMap, path::Path};

use crate::{Binary, Dlls, Facts, linux::Libraries, macos::Dylibs, package::Package};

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
                        let files = shipped.dylibs.find(path, arch).take(MOST);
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
