// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Knows the plugins that Qt loads by name, so that no file mentions them.

use std::path::Path;

use crate::{Binary, Format};

/// Programs with a window need the first one. The others are for tests and
/// special cases, but Qt starts with any of them.
fn platforms(format: Format) -> &'static [&'static str] {
    match format {
        Format::Pe => &[
            "qwindows.dll",
            "qdirect2d.dll",
            "qminimal.dll",
            "qoffscreen.dll",
        ],
        Format::Elf => &[
            "libqeglfs.so",
            "libqlinuxfb.so",
            "libqminimal.so",
            "libqoffscreen.so",
            "libqwayland.so",
            "libqwayland-egl.so",
            "libqwayland-generic.so",
            "libqxcb.so",
        ],
        Format::MachO => &[
            "libqcocoa.dylib",
            "libqminimal.dylib",
            "libqoffscreen.dylib",
        ],
    }
}

pub(crate) fn has_platform(binaries: &[Binary], format: Format) -> bool {
    binaries.iter().any(|binary| {
        let name = binary.path.file_name().and_then(|name| name.to_str());
        name.is_some_and(|name| platforms(format).contains(&&*name.to_ascii_lowercase()))
    })
}

/// Qt's own libraries have the constructors, too, but do not call them.
pub(crate) fn is_own(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_ascii_lowercase();
    name.trim_start_matches("lib").starts_with("qt")
}

/// Whether a program needs a platform: it calls the constructor of
/// `QApplication` or `QGuiApplication`, whatever the compiler makes of the name.
pub(crate) fn starts(function: &str) -> bool {
    let gcc = function.trim_start_matches('_');
    ["??0QApplication@@", "??0QGuiApplication@@"]
        .iter()
        .any(|name| function.starts_with(name))
        || ["ZN12QApplicationC", "ZN15QGuiApplicationC"]
            .iter()
            .any(|name| gcc.starts_with(name))
}
