// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Recognises the compiler of a binary, so that the advice fits.

use std::fmt;

use memchr::memmem;
use serde::Serialize;

use crate::Format;

/// What a binary was made with, as far as it can be recognised.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Toolchain {
    /// The Go compiler, with or without cgo.
    Go,
    /// C or C++ with MinGW, that is GCC or Clang.
    MinGw,
    /// Rust, whichever linker it uses.
    Rust,
    /// C or C++ with Microsoft's compiler.
    #[serde(rename = "visual-c++")]
    VisualCpp,
}

impl fmt::Display for Toolchain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Go => "Go",
            Self::MinGw => "MinGW",
            Self::Rust => "Rust",
            Self::VisualCpp => "Visual C++",
        })
    }
}

impl Toolchain {
    /// Rust and Go come first, because they use the linkers of the others.
    pub(crate) fn of(data: &[u8], format: Format) -> Option<Self> {
        if memmem::find(data, b"\xff Go buildinf:").is_some() {
            Some(Self::Go)
        } else if has_rust_paths(data) {
            Some(Self::Rust)
        } else if format != Format::Pe {
            None
        } else if memmem::find(data, b"Mingw-w64 runtime failure").is_some() {
            Some(Self::MinGw)
        } else {
            has_rich_header(data).then_some(Self::VisualCpp)
        }
    }
}

/// Messages of the standard library name its source files, which are in a
/// directory with the commit of the compiler.
fn has_rust_paths(data: &[u8]) -> bool {
    const PREFIX: &[u8] = b"/rustc/";
    memmem::find_iter(data, PREFIX).any(|at| {
        data[at + PREFIX.len()..]
            .get(..40)
            .is_some_and(|commit| commit.iter().all(u8::is_ascii_hexdigit))
    })
}

/// Microsoft's linker lists its tools between the DOS program and the header.
fn has_rich_header(data: &[u8]) -> bool {
    let start = data
        .get(0x3c..0x40)
        .and_then(|bytes| bytes.try_into().ok())
        .map(|bytes| u32::from_le_bytes(bytes) as usize);
    start
        .and_then(|start| data.get(0x40..start))
        .is_some_and(|between| memmem::find(between, b"Rich").is_some())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_the_traces_of_compilers() {
        let windows = |data: &[u8]| Toolchain::of(data, Format::Pe);
        let commit = "0123456789abcdef0123456789abcdef01234567";
        let rust = format!("panicked at /rustc/{commit}/library/core/src/option.rs");
        assert_eq!(windows(rust.as_bytes()), Some(Toolchain::Rust));
        assert_eq!(windows(b"see /rustc/ for details"), None);
        assert_eq!(windows(b"\xff Go buildinf:\x08"), Some(Toolchain::Go));
        let gcc = b"Mingw-w64 runtime failure:\n";
        assert_eq!(windows(gcc), Some(Toolchain::MinGw));
        assert_eq!(Toolchain::of(gcc, Format::MachO), None);

        let mut microsoft = vec![0; 0x100];
        microsoft[0x3c] = 0xf0;
        assert_eq!(windows(&microsoft), None);
        microsoft[0x80..0x84].copy_from_slice(b"Rich");
        assert_eq!(windows(&microsoft), Some(Toolchain::VisualCpp));
    }
}
