// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! When functions of the C++ library appeared in macOS.

use std::{collections::HashMap, sync::OnceLock};

use crate::Version;

pub(crate) const PATH: &str = "/usr/lib/libc++.1.dylib";

/// The first version of macOS that has it. For most functions nothing is known,
/// because they are older than the data.
pub(crate) fn since(symbol: &str) -> Option<Version> {
    static SYMBOLS: OnceLock<HashMap<&str, Version>> = OnceLock::new();
    let symbols = SYMBOLS.get_or_init(|| {
        let table = include_str!("../data/libcxx-macos-versions.tsv");
        (table.lines().filter(|line| !line.starts_with('#')))
            .filter_map(|line| line.split_once('\t'))
            .filter_map(|(version, symbols)| Some((version.parse().ok()?, symbols)))
            .flat_map(|(version, symbols)| symbols.split(' ').map(move |name| (name, version)))
            .collect()
    });
    symbols.get(symbol).copied()
}

/// What a programmer calls it, for the parts of C++ that matter most.
pub(crate) fn feature(symbol: &str) -> Option<&'static str> {
    let features = [
        ("3pmr", "std::pmr"),
        ("4__fs10filesystem", "std::filesystem"),
        ("8to_chars", "std::to_chars for floating-point numbers"),
        (
            "from_chars_floating",
            "std::from_chars for floating-point numbers",
        ),
        ("atomic", "waiting for std::atomic"),
        ("barrier", "std::barrier"),
        ("hash_memory", "std::hash of a newer C++ library"),
        ("is_posix_terminal", "std::print"),
    ];
    let mut features = features.into_iter();
    features.find_map(|(part, name)| symbol.contains(part).then_some(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_new_functions() {
        let destructor = "__ZNSt3__13pmr15memory_resourceD2Ev";
        assert_eq!(since(destructor), Some(Version::new(14, 0, 0)));
        assert_eq!(feature(destructor), Some("std::pmr"));
        assert_eq!(since("__ZNSt3__15mutex4lockEv"), None);
    }
}
