// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Programs that nobody can start after unpacking them.

use std::path::Path;

use crate::{Binary, Finding, Fix, Format, Severity, linux, macos, package::Package};

/// Which programs of a package lack the permission to start them.
pub(crate) struct Permissions {
    /// The systems with a program that has it.
    fine: Vec<Format>,
    /// Something else than people unpacks the package. It can add the permission.
    has_host: bool,
    /// Nobody expects it there.
    is_exempt: bool,
}

impl Permissions {
    pub fn of(package: &Package) -> Self {
        let programs = || package.binaries.iter().filter(|b| b.is_program());
        let fine = programs().filter(|program| program.executable != Some(false));
        let name = package.name.as_deref().unwrap_or_default();
        Self {
            fine: fine.map(|program| program.identity.format).collect(),
            has_host: package.host.is_some() || package.is_npm(),
            // Java and .NET unpack programs by themselves. In a package for Windows, those
            // for Linux run in its subsystem, which does not ask for the permission.
            is_exempt: name.ends_with(".jar")
                || name.ends_with(".nupkg")
                || programs().any(|program| program.identity.format == Format::Pe),
        }
    }

    pub fn check(&self, binary: &Binary) -> Option<Finding> {
        if self.is_exempt || !binary.is_program() || binary.executable != Some(false) {
            return None;
        }
        if is_for_tools(&binary.path) {
            return None;
        }
        let format = binary.identity.format;
        Some(Finding {
            rule: match format {
                Format::Pe => return None,
                Format::MachO => macos::NOT_EXECUTABLE,
                Format::Elf => linux::NOT_EXECUTABLE,
            },
            // A program that others start may get the permission from them.
            severity: match self.has_host || self.fine.contains(&format) {
                true => Severity::Warning,
                false => Severity::Error,
            },
            arch: None,
            message: "is not marked as executable; after unpacking, the system says \"Permission denied\"".into(),
            functions: Vec::new(),
            help: Some(
                "GitHub's upload-artifact and most tools on Windows lose this mark, so set it right before packing, and not on Windows",
            ),
            fix: Some(Fix {
                toolchain: None,
                how: "run this for the file before you pack it",
                line: "chmod +x FILE".into(),
            }),
        })
    }
}

/// Firmware, kernels and debug symbols look like programs, but only tools open them.
fn is_for_tools(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let extension = name.rsplit_once('.').map(|(_, extension)| extension);
    name.starts_with("vmlinux")
        || extension.is_some_and(|e| ["axf", "dbg", "debug", "elf"].contains(&e))
}
