// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Finds out whether a release has something for each system that it is meant for.

use std::{collections::BTreeSet, fmt, str::FromStr};

use crossbin_check::{Format, Report, Role};
use serde::{Deserialize, Deserializer, de};

use crate::report::Checked;

/// A system and a processor, such as `macos-arm64`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct System {
    format: Format,
    arch: String,
}

impl FromStr for System {
    type Err = &'static str;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        const WRONG: &str =
            "write windows-, macos- or linux- and a processor, as in macos-arm64 or linux-x86_64";
        let (system, arch) = name.split_once('-').ok_or(WRONG)?;
        let format = match system {
            "windows" => Format::Pe,
            "macos" => Format::MachO,
            "linux" => Format::Elf,
            _ => return Err(WRONG),
        };
        let arch = match arch {
            "" => return Err(WRONG),
            "amd64" | "x64" | "x86-64" => "x86_64",
            "aarch64" => "arm64",
            "i686" | "x86" => "i386",
            other => other,
        };
        Ok(Self {
            format,
            arch: arch.to_owned(),
        })
    }
}

impl<'de> Deserialize<'de> for System {
    fn deserialize<D: Deserializer<'de>>(value: D) -> Result<Self, D::Error> {
        let name = String::deserialize(value)?;
        name.parse()
            .map_err(|e| de::Error::custom(format!("{name}: {e}")))
    }
}

impl fmt::Display for System {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let system = match self.format {
            Format::Pe => "windows",
            Format::MachO => "macos",
            Format::Elf => "linux",
        };
        write!(f, "{system}-{}", self.arch)
    }
}

/// Systems for which there is nothing.
#[derive(Debug, Default)]
pub struct Missing {
    pub systems: Vec<System>,
    /// What there is instead.
    found: BTreeSet<System>,
    /// How many files were not checked. The systems could be there.
    not_checked: usize,
    /// Who asks for them.
    source: String,
}

impl Missing {
    pub fn of(wanted: &[System], source: String, checked: &[Checked]) -> Self {
        let reports = checked.iter().flat_map(|checked| &checked.reports);
        let found: BTreeSet<System> = reports.flat_map(systems).collect();
        let mut systems: Vec<_> = wanted.to_vec();
        systems.retain(|system| !found.contains(system));
        Self {
            systems,
            found,
            not_checked: checked.iter().map(|c| c.not_checked().count()).sum(),
            source,
        }
    }

    /// A sentence for each system.
    pub fn messages(&self) -> impl Iterator<Item = String> {
        let found: Vec<String> = self.found.iter().map(System::to_string).collect();
        let found = match found.as_slice() {
            [] => "nothing".to_owned(),
            names => names.join(", "),
        };
        let more = match self.not_checked {
            0 => "",
            _ => ", but some files were not checked",
        };
        self.systems.iter().map(move |system| {
            let source = &self.source;
            format!("there is nothing for {system}, which {source} asks for; found {found}{more}")
        })
    }
}

/// The systems that a file is for. In packages with programs, their libraries do not
/// count: one that is left over does not make a program.
fn systems(report: &Report) -> impl Iterator<Item = System> {
    let counts = matches!(report.role, Role::Program | Role::Library);
    let needs = report.needs.iter().filter(move |_| counts);
    needs.filter_map(|needs| {
        let arch = needs.arch.as_ref().or(report.identity.arches.first())?;
        Some(System {
            format: report.identity.format,
            arch: arch.clone(),
        })
    })
}
