// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Finds load-time problems in Windows (PE) and macOS (Mach-O) binaries
//! without running them, from any host.
//!
//! Every rule reports what it can prove from the file and its neighbours. What
//! could not be decided is listed in [`Report::not_checked`], so that an empty
//! list of findings is never mistaken for "works everywhere".

mod macos;
mod version;
mod windows;

use std::{
    collections::BTreeSet,
    fmt, fs, io,
    path::{Path, PathBuf},
};

use object::{Architecture, FileKind, read::macho::FatArch};
use serde::Serialize;

pub use version::Version;

/// Which systems the binary is supposed to run on.
#[derive(Debug, Clone)]
pub struct Options {
    /// Oldest Windows version that has to work.
    pub min_windows: Version,
    /// Oldest macOS version that has to work. `None` accepts whatever the binary declares.
    pub min_macos: Option<Version>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            // The first Windows 10 release.
            min_windows: Version::new(10, 0, 10240),
            min_macos: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Will not start, or not on every system asked for.
    Error,
    /// May not start; the file alone cannot settle it.
    Warning,
    /// Worth knowing.
    Info,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// Stable identifier, for filtering in scripts.
    pub rule: &'static str,
    pub severity: Severity,
    /// The architecture concerned, in a universal macOS binary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Pe,
    MachO,
    Elf,
}

/// What a file is, as far as choosing a way to run it is concerned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Identity {
    pub format: Format,
    pub arches: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Report {
    pub path: PathBuf,
    #[serde(flatten)]
    pub identity: Identity,
    pub findings: Vec<Finding>,
    /// Questions this report does not answer.
    pub not_checked: Vec<String>,
}

impl Report {
    pub fn has_errors(&self) -> bool {
        self.findings.iter().any(|f| f.severity == Severity::Error)
    }
}

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    /// Not a Windows or macOS binary.
    Unsupported,
    /// The headers are damaged or use something the parser does not know.
    Malformed(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::Unsupported => f.write_str("not a Windows or macOS binary"),
            Self::Malformed(e) => write!(f, "damaged binary: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<object::Error> for Error {
    fn from(e: object::Error) -> Self {
        Self::Malformed(e.to_string())
    }
}

/// Tells what kind of binary `data` is, or `None` if it is something else.
pub fn identify(data: &[u8]) -> Option<Identity> {
    let kind = FileKind::parse(data).ok()?;
    let (format, arches) = match kind {
        FileKind::Pe32 | FileKind::Pe64 => (Format::Pe, vec![windows::arch(data)?]),
        FileKind::MachO32 | FileKind::MachO64 | FileKind::MachOFat32 | FileKind::MachOFat64 => {
            let slices = slices(data, kind).ok()?;
            (Format::MachO, slices.into_iter().map(|s| s.0).collect())
        }
        FileKind::Elf32 | FileKind::Elf64 => (Format::Elf, vec![elf_arch(data)]),
        _ => return None,
    };
    Some(Identity { format, arches })
}

/// Checks one binary. Neighbouring files count as shipped along with it.
pub fn check(path: &Path, options: &Options) -> Result<Report, Error> {
    let data = fs::read(path)?;
    let identity = identify(&data).ok_or(Error::Unsupported)?;
    let mut report = Report {
        path: path.to_owned(),
        identity,
        findings: Vec::new(),
        not_checked: Vec::new(),
    };
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    match report.identity.format {
        Format::Pe => windows::check(&data, &file_names(dir), options, &mut report)?,
        Format::MachO => {
            let slices = slices(&data, FileKind::parse(&*data)?)?;
            let universal = slices.len() > 1;
            for (arch, slice) in slices {
                let label = universal.then(|| arch.clone());
                macos::check(slice, &arch, label, dir, options, &mut report)?;
            }
            report.not_checked.push(
                "whether every system function it uses exists on the oldest macOS version".into(),
            );
        }
        Format::Elf => return Err(Error::Unsupported),
    }
    report.findings.sort_by_key(|f| f.severity);
    Ok(report)
}

/// Lower-cased names of the files in `dir`. Windows ignores case.
fn file_names(dir: &Path) -> BTreeSet<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return BTreeSet::new();
    };
    entries
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().to_ascii_lowercase())
        .collect()
}

/// Splits a macOS binary into its per-architecture parts.
fn slices(data: &[u8], kind: FileKind) -> Result<Vec<(String, &[u8])>, Error> {
    use object::read::macho::{MachOFatFile32, MachOFatFile64};
    fn split<'a, F: FatArch>(
        data: &'a [u8],
        arches: &[F],
    ) -> Result<Vec<(String, &'a [u8])>, Error> {
        arches
            .iter()
            .map(|arch| Ok((arch_name(arch.architecture()), arch.data(data)?)))
            .collect()
    }
    match kind {
        FileKind::MachOFat32 => split(data, MachOFatFile32::parse(data)?.arches()),
        FileKind::MachOFat64 => split(data, MachOFatFile64::parse(data)?.arches()),
        _ => Ok(vec![(macos::arch(data)?, data)]),
    }
}

pub(crate) fn arch_name(arch: Architecture) -> String {
    match arch {
        Architecture::Aarch64 => "arm64".into(),
        Architecture::X86_64 => "x86_64".into(),
        Architecture::I386 => "i386".into(),
        other => format!("{other:?}").to_ascii_lowercase(),
    }
}

/// `e_machine` sits at the same place in 32-bit and 64-bit files.
fn elf_arch(data: &[u8]) -> String {
    let Some(&[a, b]) = data.get(18..20) else {
        return "unknown".into();
    };
    let machine = if data.get(5) == Some(&2) {
        u16::from_be_bytes([a, b])
    } else {
        u16::from_le_bytes([a, b])
    };
    match machine {
        3 => "i386".into(),
        62 => "x86_64".into(),
        183 => "arm64".into(),
        other => format!("elf-machine-{other}"),
    }
}
