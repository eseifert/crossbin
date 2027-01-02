// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Recognises the compiler of a binary, so that the advice fits.

use std::fmt;

use memchr::memmem;
use serde::Serialize;

use crate::{Finding, Fix, Format, Severity};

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
        if memmem::find(data, GO).is_some() {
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

/// Stands before what the Go compiler says about the program.
const GO: &[u8] = b"\xff Go buildinf:";

/// The version of x86-64 that a program in Go was built for, from 1 to 4. Each of them
/// checks this by itself when it starts.
pub(crate) fn go_processor(data: &[u8]) -> Option<u32> {
    let info = data.get(memmem::find(data, GO)?..)?;
    // Since Go 1.18, two texts follow: the version of Go, and the settings.
    if info.get(15)? & 2 == 0 {
        return None;
    }
    let (_, rest) = go_text(info.get(32..)?)?;
    let (settings, _) = go_text(rest)?;
    const NAME: &[u8] = b"\tGOAMD64=v";
    let level = settings.get(memmem::find(settings, NAME)? + NAME.len())?;
    char::from(*level).to_digit(10)
}

/// Splits off a text with its length in front, which has seven bits in each byte.
fn go_text(data: &[u8]) -> Option<(&[u8], &[u8])> {
    let end = data.iter().take(5).position(|byte| byte & 0x80 == 0)?;
    let bytes = data[..=end].iter().rev();
    let length = bytes.fold(0_u64, |length, byte| length << 7 | u64::from(byte & 0x7f));
    data[end + 1..].split_at_checked(usize::try_from(length).ok()?)
}

/// Reports a version of x86-64 that not every processor has. `check` says who looks at
/// it, and what happens.
pub(crate) fn new_processor(
    rule: &'static str,
    level: u32,
    check: &str,
    help: &'static str,
    fix: Fix,
) -> Option<Finding> {
    let (severity, name) = match level {
        0 | 1 => return None,
        // Only very old processors and some virtual ones lack this.
        2 => (Severity::Warning, "SSE4.2 (x86-64-v2)"),
        3 => (Severity::Error, "AVX2 (x86-64-v3)"),
        _ => (Severity::Error, "AVX-512 (x86-64-v4)"),
    };
    Some(Finding {
        rule,
        severity,
        arch: None,
        message: format!("needs a processor with {name}; {check}"),
        functions: Vec::new(),
        help: Some(help),
        fix: Some(fix),
    })
}

/// The same for a program in Go.
pub(crate) fn new_processor_for_go(rule: &'static str, level: u32) -> Option<Finding> {
    let fix = Fix {
        toolchain: Some(Toolchain::Go),
        how: "set this environment variable when building",
        line: "GOAMD64=v1".into(),
    };
    let check = "programs in Go check this and stop on others";
    new_processor(rule, level, check, "build it for all processors", fix)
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

    #[test]
    fn reads_the_processor_that_go_was_told() {
        let program = |flags: u8, settings: &str| {
            let mut data = b"before\xff Go buildinf:\x08".to_vec();
            data.push(flags);
            data.extend([0; 16]);
            data.extend(b"\x06go1.27");
            // More than 127 bytes need two for their number.
            let settings = format!("path\t{}\n{settings}", "a".repeat(200));
            data.extend([settings.len() as u8 | 0x80, (settings.len() >> 7) as u8]);
            data.extend(settings.bytes());
            data.extend(b"and \tGOAMD64=v4 of something else");
            data
        };
        let setting = "build\tGOARCH=amd64\nbuild\tGOAMD64=v3\n";
        assert_eq!(go_processor(&program(2, setting)), Some(3));
        assert_eq!(go_processor(&program(2, "build\tGOARCH=arm64\n")), None);
        // Before Go 1.18, there were addresses instead.
        assert_eq!(go_processor(&program(0, setting)), None);
        let whole = program(2, setting);
        for length in 0..whole.len() {
            go_processor(&whole[..length]);
        }
    }
}
