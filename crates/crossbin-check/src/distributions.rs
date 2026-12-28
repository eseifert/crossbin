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

/// Whether every distribution with glibc has the library, even a small container.
pub(crate) fn is_everywhere(library: &str) -> bool {
    const LIBRARIES: [&str; 15] = [
        "libBrokenLocale.so.1",
        "libanl.so.1",
        "libc.so.6",
        "libdl.so.2",
        "libgcc_s.so.1",
        "libm.so.6",
        "libmvec.so.1",
        "libnss_dns.so.2",
        "libnss_files.so.2",
        "libpthread.so.0",
        "libresolv.so.2",
        "librt.so.1",
        "libstdc++.so.6",
        "libthread_db.so.1",
        "libutil.so.1",
    ];
    LIBRARIES.contains(&library) || library.starts_with("ld-linux") || library.starts_with("ld64")
}

/// What [`common`] knows, sorted for the search.
const COMMON: [&str; 98] = [
    "libEGL.so.1",
    "libGL.so.1",
    "libGLESv2.so.2",
    "libGLU.so.1",
    "libGLX.so.0",
    "libGLdispatch.so.0",
    "libICE.so.6",
    "libOpenGL.so.0",
    "libSM.so.6",
    "libX11-xcb.so.1",
    "libX11.so.6",
    "libXau.so.6",
    "libXcomposite.so.1",
    "libXcursor.so.1",
    "libXdamage.so.1",
    "libXext.so.6",
    "libXfixes.so.3",
    "libXi.so.6",
    "libXinerama.so.1",
    "libXrandr.so.2",
    "libXrender.so.1",
    "libXss.so.1",
    "libXt.so.6",
    "libXtst.so.6",
    "libXxf86vm.so.1",
    "libasound.so.2",
    "libatk-1.0.so.0",
    "libatk-bridge-2.0.so.0",
    "libatomic.so.1",
    "libatspi.so.0",
    "libblkid.so.1",
    "libcairo-gobject.so.2",
    "libcairo.so.2",
    "libcap.so.2",
    "libcom_err.so.2",
    "libcups.so.2",
    "libdbus-1.so.3",
    "libdrm.so.2",
    "libexpat.so.1",
    "libfontconfig.so.1",
    "libfreetype.so.6",
    "libfribidi.so.0",
    "libgbm.so.1",
    "libgdk-3.so.0",
    "libgdk_pixbuf-2.0.so.0",
    "libgio-2.0.so.0",
    "libglib-2.0.so.0",
    "libgmodule-2.0.so.0",
    "libgmp.so.10",
    "libgobject-2.0.so.0",
    "libgpg-error.so.0",
    "libgssapi_krb5.so.2",
    "libgthread-2.0.so.0",
    "libgtk-3.so.0",
    "libharfbuzz.so.0",
    "libjack.so.0",
    "libmount.so.1",
    "libnspr4.so",
    "libnss3.so",
    "libnssutil3.so",
    "libp11-kit.so.0",
    "libpango-1.0.so.0",
    "libpangocairo-1.0.so.0",
    "libpangoft2-1.0.so.0",
    "libpipewire-0.3.so.0",
    "libplc4.so",
    "libplds4.so",
    "libpulse-simple.so.0",
    "libpulse.so.0",
    "libsecret-1.so.0",
    "libselinux.so.1",
    "libsmime3.so",
    "libsystemd.so.0",
    "libthai.so.0",
    "libudev.so.1",
    "libusb-1.0.so.0",
    "libuuid.so.1",
    "libvulkan.so.1",
    "libwayland-client.so.0",
    "libwayland-cursor.so.0",
    "libwayland-egl.so.1",
    "libxcb-dri2.so.0",
    "libxcb-dri3.so.0",
    "libxcb-glx.so.0",
    "libxcb-present.so.0",
    "libxcb-randr.so.0",
    "libxcb-render.so.0",
    "libxcb-shape.so.0",
    "libxcb-shm.so.0",
    "libxcb-sync.so.1",
    "libxcb-xfixes.so.0",
    "libxcb-xkb.so.1",
    "libxcb.so.1",
    "libxkbcommon-x11.so.0",
    "libxkbcommon.so.0",
    "libxkbfile.so.1",
    "libz.so.1",
    "libzstd.so.1",
];

/// Finds a library that every distribution offers under the same name, but that
/// is not on every computer.
pub(crate) fn common(library: &str) -> Option<&'static str> {
    let place = COMMON.binary_search(&library).ok()?;
    COMMON.get(place).copied()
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

    #[test]
    fn finds_common_libraries() {
        assert!(COMMON.is_sorted());
        assert_eq!(common("libX11.so.6"), Some("libX11.so.6"));
        assert_eq!(common("libssl.so.3"), None);
        assert!(is_everywhere("libc.so.6") && !is_everywhere("libGL.so.1"));
    }
}
