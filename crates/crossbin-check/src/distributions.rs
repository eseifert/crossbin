// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What Linux distributions have in common, and since when.

use crate::Version;

/// Which GCC the C++ library of a distribution comes from: the newest one among
/// the distributions with this glibc, so that nobody gets a false alarm.
const GCC_BY_GLIBC: [(Version, u32); 13] = [
    // CentOS 7
    (Version::new(2, 17, 0), 4),
    // Ubuntu 16.04
    (Version::new(2, 23, 0), 5),
    // Debian 9
    (Version::new(2, 24, 0), 6),
    // Amazon Linux 2
    (Version::new(2, 26, 0), 7),
    // Ubuntu 18.04, RHEL 8, Debian 10
    (Version::new(2, 27, 0), 8),
    // Ubuntu 20.04, Debian 11
    (Version::new(2, 31, 0), 10),
    // RHEL 9
    (Version::new(2, 34, 0), 11),
    // Ubuntu 22.04, Debian 12
    (Version::new(2, 35, 0), 12),
    // Fedora 38
    (Version::new(2, 37, 0), 13),
    // Ubuntu 24.04, RHEL 10, Debian 13
    (Version::new(2, 39, 0), 14),
    // Fedora 42
    (Version::new(2, 41, 0), 15),
    (Version::new(2, 42, 0), 15),
    (Version::new(2, 43, 0), 16),
];

/// The GCC of distributions with this glibc.
pub(crate) fn usual_gcc(glibc: Version) -> u32 {
    let mut known = GCC_BY_GLIBC.iter().rev();
    known.find(|(since, _)| *since <= glibc).map_or(4, |e| e.1)
}

/// Which GCC has introduced a version of its libraries, such as
/// `GLIBCXX_3.4.30`, going by <https://gcc.gnu.org/onlinedocs/libstdc++/manual/abi.html>.
/// `None` if it is not known.
pub(crate) fn gcc_of(version: &str) -> Option<u32> {
    let (kind, number) = version.split_once('_')?;
    let number: Version = number.parse().ok()?;
    let old = |last| (number.patch <= last).then_some(4);
    match (kind, number.major, number.minor) {
        ("GCC", major, _) => Some(major),
        ("GLIBCXX", 3, 4) => old(20).or(match number.patch {
            21 => Some(5),
            22 => Some(6),
            23 | 24 => Some(7),
            25 => Some(8),
            26..=28 => Some(9),
            29 => Some(11),
            30 => Some(12),
            31 | 32 => Some(13),
            33 => Some(14),
            34 => Some(15),
            35 => Some(16),
            // Newer than this list.
            _ => Some(17),
        }),
        ("CXXABI", 1, 3) => old(8).or(match number.patch {
            9 => Some(5),
            10 => Some(6),
            11 => Some(7),
            12 => Some(9),
            13 => Some(11),
            14 => Some(13),
            15 => Some(14),
            16 => Some(15),
            17 => Some(16),
            _ => Some(17),
        }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_the_gcc_of_libraries() {
        assert_eq!(gcc_of("GLIBCXX_3.4"), Some(4));
        assert_eq!(gcc_of("GLIBCXX_3.4.30"), Some(12));
        assert_eq!(gcc_of("GLIBCXX_3.4.999"), Some(17));
        assert_eq!(gcc_of("GLIBCXX_LDBL_3.4"), None);
        assert_eq!(gcc_of("CXXABI_1.3.13"), Some(11));
        assert_eq!(gcc_of("CXXABI_TM_1"), None);
        assert_eq!(gcc_of("GCC_14.0.0"), Some(14));
        assert_eq!(usual_gcc(Version::new(2, 28, 0)), 8);
        assert_eq!(usual_gcc(Version::new(2, 5, 0)), 4);
        assert_eq!(usual_gcc(Version::new(2, 36, 0)), 12);
    }
}
