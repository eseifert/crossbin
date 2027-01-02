// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#![doc = include_str!("../README.md")]
#![warn(missing_docs)]

mod apfs;
mod archive;
mod cabinet;
mod compare;
mod compound;
mod distributions;
mod dmg;
mod hfs;
mod host;
mod image;
mod jemalloc;
mod libcxx;
mod links;
mod linux;
mod listing;
mod lzx;
mod macos;
mod manifest;
mod msi;
mod names;
mod nsis;
mod package;
mod permissions;
mod processors;
mod pyinstaller;
mod qt;
mod rpm;
mod rules;
mod sevenz;
mod similar;
mod sparse;
mod squashfs;
mod swift;
mod toolchain;
mod version;
mod windows;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fmt, fs, io,
    path::{Path, PathBuf},
};

use object::{Architecture, FileKind, read::macho::FatArch};
use serde::Serialize;

pub use compare::{Change, Comparison, Pair, compare};
pub use rules::{explain, rules};
pub use toolchain::Toolchain;
pub use version::Version;

use host::Host;
use links::Shipped;
use macos::{Dylibs, Promise, Surroundings};
use package::{Found, Package};
use permissions::Permissions;
use processors::Misleading;

/// Which systems the binary is supposed to run on.
#[derive(Debug, Clone)]
pub struct Options {
    /// Oldest Windows version that has to work.
    pub min_windows: Version,
    /// Oldest macOS version that has to work. `None` accepts whatever the binary declares.
    pub min_macos: Option<Version>,
    /// Oldest version of the GNU C library that has to work on Linux. `None` means
    /// what a Python wheel or a package for Debian promises, or else 2.28, which
    /// RHEL 8 has.
    pub min_glibc: Option<Version>,
}

impl Options {
    /// The glibc of RHEL 8, which gets support until 2029.
    pub const OLDEST_GLIBC: Version = Version::new(2, 28, 0);
}

impl Default for Options {
    fn default() -> Self {
        Self {
            // Windows 10 1809, the oldest with regular support, until 2029.
            min_windows: Version::new(10, 0, 17763),
            min_macos: None,
            min_glibc: None,
        }
    }
}

/// How bad a [`Finding`] is. The worst comes first in the order.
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

/// One problem of one binary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    /// Stable identifier, for filtering in scripts. See [`explain`].
    pub rule: &'static str,
    /// Whether the binary will fail or only may fail.
    pub severity: Severity,
    /// The architecture concerned, in a universal macOS binary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    /// One sentence for people.
    pub message: String,
    /// The functions that cause it, if they are few. So far only for versions of
    /// glibc, where others may need one that is older, but still too new.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub functions: Vec<String>,
    /// What to do about it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<&'static str>,
    /// Something to copy, if the solution fits into a line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<Fix>,
}

impl Finding {
    /// What the same problem of a file most likely still has in the next release,
    /// whatever version is in the names of packages and libraries. `path` is that of
    /// the [`Report`]. Tools that compare reports can use a hash of it.
    ///
    /// Two findings of a file can have the same one, for example about two versions
    /// of a library.
    pub fn identity(&self, path: &Path) -> String {
        let path = path.to_string_lossy();
        let path = similar::without_versions(path.strip_prefix("./").unwrap_or(&path));
        let arch = self.arch.as_deref().unwrap_or_default();
        let subject = compare::subject(&self.message);
        [&path, arch, self.rule, &subject].join("\0")
    }
}

/// A line that solves a problem in most projects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Fix {
    /// The compiler that it is for, unless it is for all.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toolchain: Option<Toolchain>,
    /// Where the line belongs.
    pub how: &'static str,
    /// The line to copy.
    pub line: String,
}

/// The kind of binary, and with it the system that it is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// Windows.
    Pe,
    /// macOS.
    MachO,
    /// Linux.
    Elf,
}

/// What a file is, as far as choosing a way to run it is concerned.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Identity {
    /// Tells the system.
    pub format: Format,
    /// Such as `x86_64` or `arm64`. Universal macOS binaries have several.
    pub arches: Vec<String>,
}

/// What a binary needs from the computer, even if that is no problem. What the
/// package brings along is left out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Needs {
    /// The architecture concerned, in a universal macOS binary.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    /// The oldest Windows, going by the header and the documentation of the
    /// functions. Those without a documented version can need a newer one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows: Option<Version>,
    /// The oldest macOS, going by the header and the C++ library.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub macos: Option<Version>,
    /// The oldest glibc. `None` if the binary asks for no version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glibc: Option<Version>,
    /// The oldest GCC whose `libstdc++` and `libgcc` are new enough.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gcc: Option<u32>,
    /// Libraries that are not in the package, by the names that the binary has for
    /// them. Those of the system and those that it can start without belong to them.
    pub libraries: BTreeSet<String>,
}

/// What a file is there for, as far as the links between the files tell.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(tag = "role", rename_all = "lowercase")]
pub enum Role {
    /// A program.
    Program,
    /// A library without which a program in the package does not start.
    Linked {
        /// These programs link it, directly or through other libraries.
        programs: Vec<PathBuf>,
        /// There are more programs than that.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        more: bool,
        /// A library that links it, if no program does so directly.
        #[serde(skip_serializing_if = "Option::is_none")]
        through: Option<PathBuf>,
    },
    /// A library that no program in the package links. Often, it is a plugin that
    /// a program loads later, but it can also be left over.
    Unlinked,
    /// A library in a package without programs for the same system, or with those of
    /// PyInstaller, where Python loads the libraries.
    #[default]
    Library,
}

/// The result for one binary.
#[derive(Debug, Clone, Serialize)]
pub struct Report {
    /// The file. In a package, the path of the package and the one inside it.
    pub path: PathBuf,
    /// What the file is.
    #[serde(flatten)]
    pub identity: Identity,
    /// What it was made with, if it is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub toolchain: Option<Toolchain>,
    /// Whether it is a program, or which program needs it.
    #[serde(flatten)]
    pub role: Role,
    /// What it needs from the computer, for each architecture that something in
    /// the package uses. Empty if the file was left out, see `not_checked`.
    pub needs: Vec<Needs>,
    /// Problems, the worst first.
    pub findings: Vec<Finding>,
    /// Questions this report does not answer.
    pub not_checked: Vec<Gap>,
}

/// A question that the file alone cannot answer.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Gap {
    /// So many imported functions have no documented minimum Windows version.
    WindowsFunctions(usize),
    /// Apart from the C++ library, nothing is known about when functions of macOS
    /// appeared.
    MacFunctions,
    /// The file is an installer, or a program that unpacks itself.
    PackedFiles,
    /// The file needs the Visual C++ runtime, which its installer does not contain, but
    /// mentions. It may ask for it, or get it from elsewhere.
    InstallerRuntime,
    /// The program is packed with UPX, which hides what it needs. It unpacks itself when
    /// it starts.
    Upx,
    /// The program was made with PyInstaller, and not all libraries inside could be read.
    PyInstaller,
    /// A Windows file is part of a macOS app. Tools for Python, for example,
    /// bring such files along, and nobody can start them there.
    WindowsFilesInApp,
    /// setuptools brings programs for Windows along that it copies when it installs
    /// scripts.
    SetuptoolsLaunchers,
    /// The file needs these libraries, which every Linux distribution offers, but
    /// which are not on every computer.
    SystemLibraries(BTreeSet<&'static str>),
    /// The file needs these libraries, and its package, such as a `.deb` file, asks for
    /// others that probably have them.
    DependencyLibraries(BTreeSet<String>),
    /// The package has the libraries that a Linux file needs, but the file does not
    /// say where. Often, a script sets `LD_LIBRARY_PATH`.
    LibraryPath,
    /// The list of functions that the file offers or needs is damaged or too long.
    Names,
    /// The files inside of an AppImage. Crossbin opens it if its name ends with
    /// `.AppImage` and it contains a SquashFS image.
    AppImageFiles,
    /// The file is for this system, for which there are no checks.
    OtherSystem(&'static str),
}

impl fmt::Display for Gap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WindowsFunctions(count) => write!(
                f,
                "{count} imported functions without a documented minimum Windows version"
            ),
            Self::MacFunctions => f.write_str(
                "whether the oldest macOS version has every system function it uses, apart from C++",
            ),
            Self::PackedFiles => f.write_str(
                "the files packed into an installer; check them before packing, or unpack it, for example with innoextract or 7-Zip",
            ),
            Self::InstallerRuntime => f.write_str(
                "whether the installer takes care of the Visual C++ runtime, which it mentions",
            ),
            Self::Upx => f.write_str(
                "what programs packed with UPX need; check them before packing, or unpack them with `upx -d`",
            ),
            Self::PyInstaller => f.write_str(
                "some libraries inside of programs made with PyInstaller; check the folder that it makes with --onedir",
            ),
            Self::WindowsFilesInApp => {
                f.write_str("Windows files in macOS apps, because nobody can start them there")
            }
            Self::SetuptoolsLaunchers => f.write_str(
                "the launchers of setuptools for Windows, because nobody starts them where they are",
            ),
            Self::SystemLibraries(names) => {
                let names: Vec<&str> = names.iter().copied().collect();
                let names = names.join(", ");
                write!(
                    f,
                    "whether these libraries of the system are installed, which servers and containers often lack: {names}"
                )
            }
            Self::DependencyLibraries(names) => {
                let names: Vec<&str> = names.iter().map(String::as_str).collect();
                let names = names.join(", ");
                write!(
                    f,
                    "whether the packages that this one depends on have these libraries: {names}"
                )
            }
            Self::LibraryPath => f.write_str(
                "whether something tells Linux programs where the libraries of the package are, such as a script with LD_LIBRARY_PATH",
            ),
            Self::Names => f.write_str(
                "whether the libraries have all functions that are needed, because a list in this file is damaged or too long",
            ),
            Self::AppImageFiles => f.write_str(
                "the files inside of the AppImage; its name has to end with .AppImage, and only SquashFS images can be opened",
            ),
            Self::OtherSystem(system) => write!(f, "files for {system}, for which there are no checks"),
        }
    }
}

impl Serialize for Gap {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl Report {
    /// Whether the binary will not start on some system it is meant for.
    pub fn has_errors(&self) -> bool {
        self.findings.iter().any(|f| f.severity == Severity::Error)
    }
}

/// Why a file could not be checked.
#[derive(Debug)]
pub enum Error {
    /// It could not be read.
    Io(io::Error),
    /// Not a Windows, macOS or Linux binary.
    Unsupported,
    /// A package of a kind that has to be unpacked first.
    Unopened,
    /// A file in a package that would need too much memory.
    TooLarge,
    /// The headers are damaged or use something the parser does not know.
    Malformed(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => e.fmt(f),
            Self::Unsupported => f.write_str("not a Windows, macOS or Linux binary"),
            Self::Unopened => f.write_str("unpack it first, for example with 7-Zip"),
            Self::TooLarge => f.write_str("larger than 1 GiB, so unpack the package first"),
            Self::Malformed(e) => write!(f, "damaged file: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        match e.downcast::<Self>() {
            Ok(own) => own,
            // Not from the system, but from something that unpacks.
            Err(e) if e.raw_os_error().is_none() => Self::Malformed(e.to_string()),
            Err(e) => Self::Io(e),
        }
    }
}

impl From<zip::result::ZipError> for Error {
    fn from(e: zip::result::ZipError) -> Self {
        match e {
            zip::result::ZipError::Io(e) => e.into(),
            other => Self::Malformed(other.to_string()),
        }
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
            // A static library for several processors has the format of a program.
            let mut parts = slices.iter();
            if !slices.is_empty() && parts.all(|(_, part)| part.starts_with(b"!<arch>\n")) {
                return None;
            }
            (Format::MachO, slices.into_iter().map(|s| s.0).collect())
        }
        FileKind::Elf32 | FileKind::Elf64 => (Format::Elf, vec![elf_arch(data)]),
        _ => return None,
    };
    Some(Identity { format, arches })
}

struct Binary {
    path: PathBuf,
    identity: Identity,
    toolchain: Option<Toolchain>,
    /// UPX hides what the file needs.
    upx: bool,
    /// The files that are packed into the program, until they are opened.
    inside: Option<Inside>,
    /// Where the loader of PyInstaller makes the system look for libraries.
    folder: Option<PathBuf>,
    facts: Facts,
    /// Whether people can start it after unpacking its package, if that is known.
    executable: Option<bool>,
}

/// Files that a program unpacks when it starts.
enum Inside {
    /// The libraries, unless they are next to the program.
    PyInstaller(pyinstaller::Archive),
    Nsis(nsis::Installer),
    /// An archive of 7-Zip, which begins here.
    SevenZip(usize),
    /// Something else, or damaged.
    Unknown,
}

impl Inside {
    fn of_windows(data: &[u8], end: usize) -> Self {
        /// 7-Zip allows some settings before the archive.
        const LONGEST_SETTINGS: usize = 1 << 14;
        if let Some(installer) = nsis::read(data, end) {
            return Self::Nsis(installer);
        }
        let rest = data.get(end..).unwrap_or_default();
        let start = &rest[..rest.len().min(LONGEST_SETTINGS)];
        let archive = memchr::memmem::find(start, sevenz::MAGIC);
        archive.map_or(Self::Unknown, |at| Self::SevenZip(end + at))
    }
}

enum Facts {
    Windows(windows::Facts),
    /// One entry per architecture.
    MacOs(Vec<(String, macos::Facts)>),
    Linux(linux::Facts),
}

impl Binary {
    /// About how much memory it needs, without its path.
    fn size(&self) -> usize {
        size_of::<Self>()
            + match &self.facts {
                Facts::Windows(facts) => facts.size(),
                Facts::MacOs(parts) => parts.iter().map(|(_, facts)| facts.size()).sum(),
                Facts::Linux(facts) => facts.size(),
            }
    }

    fn parse(path: &Path, data: &[u8]) -> Result<Self, Error> {
        let identity = identify(data).ok_or(Error::Unsupported)?;
        let mut upx = is_upx(data);
        let facts = match identity.format {
            Format::Pe => Facts::Windows(windows::read(data)?),
            Format::MachO => {
                let slices = slices(data, FileKind::parse(data)?)?;
                // Otherwise, thousands of them could be the same.
                if slices.iter().map(|(_, slice)| slice.len()).sum::<usize>() > data.len() {
                    return Err(Error::Malformed("its parts overlap".into()));
                }
                upx |= slices.iter().any(|(_, slice)| is_upx(slice));
                let read = |(arch, slice)| Ok((arch, macos::read(slice)?));
                Facts::MacOs(slices.into_iter().map(read).collect::<Result<_, Error>>()?)
            }
            // Programs for graphics cards and the like have this format, too.
            Format::Elf if identity.arches.iter().any(|arch| arch.starts_with("elf-")) => {
                return Err(Error::Unsupported);
            }
            Format::Elf => Facts::Linux(linux::read(data)?),
        };
        let mut binary = Self {
            path: path.to_owned(),
            toolchain: Toolchain::of(data, identity.format),
            identity,
            upx,
            inside: None,
            folder: None,
            facts,
            executable: None,
        };
        if let Some(archive) = pyinstaller::read(data).filter(|_| binary.is_program()) {
            let folder = match &archive.folder {
                _ if archive.has_files() => path.to_owned(),
                Some(name) => binary.dir().join(name),
                None => binary.dir().to_owned(),
            };
            binary.folder = Some(folder);
            let archive = Some(archive).filter(pyinstaller::Archive::has_files);
            binary.inside = archive.map(Inside::PyInstaller);
        } else if let Some(end) = binary.windows().and_then(|facts| facts.packed) {
            binary.inside = Some(Inside::of_windows(data, end));
        }
        Ok(binary)
    }

    fn dir(&self) -> &Path {
        match self.path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => Path::new("."),
        }
    }

    /// A program rather than a library.
    fn is_program(&self) -> bool {
        match &self.facts {
            Facts::Windows(facts) => facts.program,
            Facts::MacOs(slices) => slices.iter().any(|(_, facts)| facts.program),
            Facts::Linux(facts) => facts.program,
        }
    }

    fn windows(&self) -> Option<&windows::Facts> {
        match &self.facts {
            Facts::Windows(facts) => Some(facts),
            _ => None,
        }
    }

    fn macos(&self, arch: &str) -> Option<&macos::Facts> {
        let mut slices = self.macos_slices().iter();
        Some(&slices.find(|slice| slice.0 == arch)?.1)
    }

    fn macos_slices(&self) -> &[(String, macos::Facts)] {
        match &self.facts {
            Facts::MacOs(slices) => slices,
            _ => &[],
        }
    }

    fn linux(&self) -> Option<&linux::Facts> {
        match &self.facts {
            Facts::Linux(facts) => Some(facts),
            _ => None,
        }
    }
}

/// Checks one binary. Neighbouring files count as shipped along with it.
pub fn check(path: &Path, options: &Options) -> Result<Report, Error> {
    let package = Package::of_file(Binary::parse(path, &fs::read(path)?)?);
    let mut failures = Vec::new();
    let report = judge(&mut [package], &mut failures, options).pop();
    report.ok_or_else(|| failures.pop().map_or(Error::Unsupported, |(_, e)| e))
}

/// The result of [`check_all`].
#[derive(Debug, Default)]
pub struct Checked {
    /// One for each binary.
    pub reports: Vec<Report>,
    /// Files that could not be checked.
    pub failures: Vec<(PathBuf, Error)>,
    /// Packages in the directory or package that have to be unpacked first, because
    /// Crossbin does not know the kind, or because they are too large or too deep
    /// inside of others.
    pub unopened: Vec<PathBuf>,
}

/// Checks a binary, a package (`.whl`, `.gem`, `.jar`, `.zip`, `.tar.xz`), or
/// everything in a directory, including the packages there. Knowing all files,
/// it finds what programs bring along for their plugins, and binaries that need
/// a newer macOS than the rest.
///
/// Files in packages have the path of the package and the one inside it.
pub fn check_all(path: &Path, options: &Options) -> Checked {
    let Found {
        mut packages,
        mut failures,
        unopened,
    } = package::find(path);
    Checked {
        reports: judge(&mut packages, &mut failures, options),
        failures,
        unopened,
    }
}

/// Returns one report for each binary. Takes all binaries out of a package that only
/// makes this slow, and adds it to the failures.
fn judge(
    packages: &mut [Package],
    failures: &mut Vec<(PathBuf, Error)>,
    options: &Options,
) -> Vec<Report> {
    let mut reports = Vec::new();
    let oldest = oldest_macos(packages);
    for package in &*packages {
        let first = reports.len();
        let programs = Programs::of(package);
        let shipped = Shipped::of(package);
        let (dlls, dylibs, libraries) = (&shipped.dlls, &shipped.dylibs, &shipped.libraries);
        let misleading = Misleading::of(package);
        let permissions = Permissions::of(package);
        for binary in &package.binaries {
            if package.is_endless() {
                break;
            }
            let mut report = Report {
                path: binary.path.clone(),
                identity: binary.identity.clone(),
                toolchain: binary.toolchain,
                role: Role::default(),
                needs: Vec::new(),
                findings: Vec::new(),
                not_checked: Vec::new(),
            };
            match &binary.facts {
                Facts::Windows(_) if app_of(&binary.path).is_some() => {
                    report.not_checked.push(Gap::WindowsFilesInApp);
                }
                Facts::Windows(_) if is_setuptools_launcher(&binary.path) => {
                    report.not_checked.push(Gap::SetuptoolsLaunchers);
                }
                Facts::Windows(facts) => {
                    if facts.unread_names {
                        report.not_checked.push(Gap::Names);
                    }
                    let shipped = |dll: &str| dlls.find(dll, binary, facts.program);
                    windows::judge(facts, &shipped, package.host, options, &mut report);
                    if package.names_runtime {
                        let count = report.findings.len();
                        report.findings.retain(|f| f.rule != "win-vc-runtime");
                        if report.findings.len() < count {
                            report.not_checked.push(Gap::InstallerRuntime);
                        }
                    }
                    if let Some(assemblies) = dlls.assemblies.get(&*binary.path) {
                        windows::judge_manifest(facts, assemblies, &mut report);
                    }
                    if !dlls.qt_platform {
                        windows::judge_qt(facts, &shipped, &mut report);
                    }
                }
                Facts::MacOs(slices) => {
                    let used = used_arches(package, binary);
                    for (arch, facts) in slices {
                        if used.as_ref().is_some_and(|used| !used.contains(arch)) {
                            continue;
                        }
                        let label = (slices.len() > 1).then(|| arch.clone());
                        let oldest = oldest.get(arch.as_str()).copied();
                        let around = surroundings(package, &programs, oldest, dylibs, binary, arch);
                        macos::judge(facts, arch, label, &around, options, &mut report);
                    }
                    report.not_checked.push(Gap::MacFunctions);
                    if slices.iter().any(|(_, facts)| facts.unread_names) {
                        report.not_checked.push(Gap::Names);
                    }
                }
                Facts::Linux(facts) => {
                    linux::judge(facts, binary, package, libraries, options, &mut report);
                }
            }
            let of_python = matches!(binary.inside, Some(Inside::PyInstaller(_)));
            if binary.inside.is_some() && !of_python {
                report.not_checked.push(Gap::PackedFiles);
            }
            let hidden = [(binary.upx, Gap::Upx), (of_python, Gap::PyInstaller)];
            for (_, gap) in hidden.into_iter().filter(|(is_so, _)| *is_so) {
                // What is left are the needs of the part that unpacks the rest.
                report.needs.clear();
                report.not_checked.push(gap);
            }
            report.findings.extend(misleading.check(binary));
            report.findings.extend(permissions.check(binary));
            report.findings.sort_by_key(|f| f.severity);
            reports.push(report);
        }
        for ((report, role), binary) in reports[first..]
            .iter_mut()
            .zip(links::roles(package, &shipped))
            .zip(&package.binaries)
        {
            if role == Role::Unlinked {
                // Everything that is linked with this library loads the other file.
                let is_spare = dylibs.is_spare(binary);
                for finding in &mut report.findings {
                    // What is missing everywhere is missing for its developers, too. So
                    // it is most often a part that they left out on purpose.
                    if is_spare || finding.rule == "mac-missing-dylib" {
                        finding.severity = finding.severity.max(Severity::Warning);
                    }
                }
            }
            report.role = role;
        }
        if package.is_endless() {
            reports.truncate(first);
        }
    }
    for package in packages {
        if package.is_endless() {
            let first = package.binaries.first().map(|binary| binary.path.clone());
            let path = package.root.clone().or(first).unwrap_or_default();
            failures.push((path, too_many_searches()));
            package.binaries.clear();
        }
        package.forget_steps();
    }
    reports
}

fn too_many_searches() -> Error {
    let message = "its files look for many more libraries than those of real packages do";
    Error::Malformed(message.into())
}

/// UPX writes its name behind the headers, whatever the system.
fn is_upx(data: &[u8]) -> bool {
    let start = &data[..data.len().min(1024)];
    memchr::memmem::find(start, b"UPX!").is_some()
}

/// Keeps a shell from doing anything else with a name than passing it on, as people
/// copy the line, and a hostile file can contain any name.
fn shell_word(name: &str) -> String {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "@%_+=:,./-".contains(c);
    if !name.is_empty() && name.chars().all(is_plain) {
        return name.to_owned();
    }
    format!("'{}'", name.replace('\'', r"'\''"))
}

/// Lists names in a message, but not hundreds of them.
fn shorten(names: &[&str]) -> String {
    match names {
        [a, b, c, _, ..] => format!("{a}, {b}, {c} and {} more", names.len() - 3),
        few => few.join(", "),
    }
}

/// The DLLs of a package, or whatever has the name of one.
struct Dlls<'a> {
    package: &'a Package,
    /// The files of each directory by name. Not all of them are binaries.
    dirs: BTreeMap<PathBuf, BTreeMap<String, Option<&'a Binary>>>,
    /// Directories of programs with their assemblies, and those of delvewheel and
    /// PyInstaller.
    shared: Vec<Place>,
    /// Those of Windows itself, where programs look, too.
    system: BTreeSet<PathBuf>,
    /// Which of them have a file with this name.
    names: HashMap<String, Vec<usize>>,
    /// The assemblies of each binary.
    assemblies: BTreeMap<&'a Path, Assemblies>,
    /// The package has a plugin that Qt needs for windows.
    qt_platform: bool,
}

/// Where Windows looks for DLLs.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Place {
    dir: PathBuf,
    /// For an assembly, the only DLLs that others can use.
    only: Option<Vec<String>>,
}

impl Place {
    fn of(dir: &Path) -> Self {
        Self {
            dir: dir.to_owned(),
            only: None,
        }
    }

    fn may_have(&self, name: &str, package: &Package) -> bool {
        self.only.as_ref().is_none_or(|names| {
            package.may_search(names.len()) && names.iter().any(|other| other == name)
        })
    }
}

impl<'a> Dlls<'a> {
    fn of(package: &'a Package) -> Self {
        let mut dlls = Self {
            package,
            dirs: BTreeMap::new(),
            shared: Vec::new(),
            system: package.system_dirs().collect(),
            names: HashMap::new(),
            assemblies: BTreeMap::new(),
            qt_platform: qt::has_platform(&package.binaries, Format::Pe),
        };
        let mut known = HashSet::new();
        for dir in package.system_dirs() {
            dlls.list(package, &dir);
            dlls.shared.push(Place::of(&dir));
        }
        for binary in &package.binaries {
            let Some(facts) = binary.windows() else {
                continue;
            };
            let dir = binary.dir();
            let assemblies = Assemblies::of(package, binary, facts);
            if facts.program || dir.extension().is_some_and(|e| e == "libs") {
                for place in [Place::of(dir)].iter().chain(&assemblies.places) {
                    if known.insert(place.clone()) {
                        dlls.shared.push(place.clone());
                    }
                }
            }
            if let Some(folder) = &binary.folder {
                let place = Place::of(folder);
                dlls.list(package, &place.dir);
                if known.insert(place.clone()) {
                    dlls.shared.push(place);
                }
            }
            for place in &assemblies.places {
                dlls.list(package, &place.dir);
            }
            dlls.assemblies.insert(&binary.path, assemblies);
            if let Some(name) = binary.path.file_name() {
                let name = name.to_string_lossy().to_ascii_lowercase();
                dlls.list(package, dir).insert(name, Some(binary));
            }
        }
        for (index, place) in dlls.shared.iter().enumerate() {
            let names = dlls
                .dirs
                .get(&place.dir)
                .into_iter()
                .flat_map(BTreeMap::keys);
            let names = names.take_while(|_| package.may_search(1));
            for name in names.filter(|name| place.may_have(name, package)) {
                dlls.names.entry(name.clone()).or_default().push(index);
            }
        }
        dlls
    }

    fn list(&mut self, package: &Package, dir: &Path) -> &mut BTreeMap<String, Option<&'a Binary>> {
        self.dirs.entry(dir.to_owned()).or_insert_with(|| {
            let names = package.names_in(dir).into_iter();
            names.map(|name| (name, None)).collect()
        })
    }

    /// Finds a DLL as Windows does: it looks into the assemblies that a manifest
    /// names, and into the directory of the running program, also for libraries
    /// which that program loads from elsewhere. For Python wheels, delvewheel
    /// adds a directory `NAME.libs` and makes Python look there. The programs of
    /// PyInstaller have a folder, too.
    ///
    /// Returns `None` if there is no such file. The list is empty if there is
    /// one, but nothing is known about whether it fits.
    fn find(&self, name: &str, user: &Binary, program: bool) -> Option<Vec<&'a Binary>> {
        let own = Place::of(user.dir());
        let assemblies = self.assemblies.get(&*user.path);
        let assemblies = assemblies.into_iter().flat_map(|all| &all.places);
        let assemblies = assemblies.filter(|place| place.may_have(name, self.package));
        let shared = self.names.get(name).into_iter().flatten();
        let shared = shared
            .take_while(|_| self.package.may_search(1))
            .filter_map(|index| self.shared.get(*index))
            .filter(|place| !program || self.system.contains(&place.dir));
        let mut known = HashSet::new();
        let files: Vec<_> = [&own]
            .into_iter()
            .chain(assemblies)
            .chain(shared)
            .filter(|place| known.insert(&place.dir))
            .filter_map(|place| Some((&place.dir, *self.dirs.get(&place.dir)?.get(name)?)))
            .collect();
        if files.is_empty() {
            return None;
        }
        let known: Option<Vec<_>> = files
            .into_iter()
            .map(|(dir, file)| Some((dir, file?)))
            .collect();
        let fits = |file: &Binary| file.identity.arches == user.identity.arches;
        // Programs for another architecture say nothing about this library.
        let mut known = known.unwrap_or_default();
        known.retain(|(dir, file)| **dir == own.dir || fits(file));
        if known.iter().any(|(_, file)| fits(file)) {
            known.retain(|(_, file)| fits(file));
        }
        Some(known.into_iter().map(|(_, file)| file).collect())
    }
}

/// What the manifest of a binary asks for.
struct Assemblies {
    asked: Vec<String>,
    places: Vec<Place>,
    /// Those that the package does not have.
    missing: Vec<String>,
}

impl Assemblies {
    /// Looks for assemblies as Windows does: next to the binary, and there in a
    /// directory with the name of the assembly.
    fn of(package: &Package, binary: &Binary, facts: &windows::Facts) -> Self {
        let dir = binary.dir();
        let find = |name: &str| {
            // Nobody but a hostile file leads to another place.
            if name.contains(['/', '\\']) {
                return None;
            }
            let file = format!("{name}.manifest");
            let mut dirs = [dir.to_owned(), dir.join(name)].into_iter();
            dirs.find_map(|dir| {
                let only = Some(package.manifest(&dir, &file)?.files);
                Some(Place { dir, only })
            })
        };
        let outside = || {
            // Without a manifest inside, Windows takes the file next to a program.
            let name = binary.path.file_name().filter(|_| facts.program)?;
            package.manifest(dir, &format!("{}.manifest", name.to_string_lossy()))
        };
        let inside = facts.assemblies.clone();
        let asked = inside.or_else(|| Some(outside()?.needs));
        let mut all = Self {
            asked: asked.unwrap_or_default(),
            places: Vec::new(),
            missing: Vec::new(),
        };
        for name in &all.asked {
            match find(name) {
                Some(place) => all.places.push(place),
                None => all.missing.push(name.clone()),
            }
        }
        all
    }
}

/// The directory of the macOS app that the file is in.
fn app_of(file: &Path) -> Option<&Path> {
    let mut dirs = file.ancestors().skip(1);
    dirs.find(|dir| dir.extension().is_some_and(|extension| extension == "app"))
}

/// Whether setuptools copies this program when it installs scripts, and came along
/// with Python. In a release of setuptools itself, the launchers have to work.
fn is_setuptools_launcher(file: &Path) -> bool {
    let Some(dir) = file.parent().filter(|dir| dir.ends_with("setuptools")) else {
        return false;
    };
    let name = file.file_name().and_then(|name| name.to_str());
    let kind = name.and_then(|name| name.strip_suffix(".exe")?.split('-').next());
    let python = ["site-packages", "dist-packages", "ensurepip"];
    matches!(kind, Some("cli" | "gui"))
        && (dir.iter()).any(|part| python.iter().any(|name| part == *name))
}

/// The architectures of the programs that load a library, if they are known and
/// the library has at least one of them. Nobody loads its other parts.
fn used_arches(package: &Package, library: &Binary) -> Option<BTreeSet<String>> {
    let app = app_of(&library.path);
    let own: BTreeSet<&str> = (library.macos_slices().iter())
        .map(|(arch, _)| arch.as_str())
        .collect();
    if own.len() < 2
        || library
            .macos_slices()
            .iter()
            .any(|(_, facts)| facts.program)
    {
        return None;
    }
    // Each step is a short one.
    package.may_search(package.binaries.len() / 16);
    let programs = app.map(|app| app.join("Contents/MacOS"));
    let used: BTreeSet<String> = package
        .binaries
        .iter()
        // An app may contain helpers for more systems than it runs on itself.
        .filter(|other| programs.as_ref().is_none_or(|dir| other.dir() == dir))
        .flat_map(Binary::macos_slices)
        .filter(|(_, facts)| facts.program)
        .map(|(arch, _)| arch.clone())
        .collect();
    used.iter()
        .any(|arch| own.contains(arch.as_str()))
        .then_some(used)
}

/// The oldest macOS that any binary for each architecture works on.
fn oldest_macos(packages: &[Package]) -> BTreeMap<&str, Version> {
    let mut oldest = BTreeMap::new();
    for binary in packages.iter().flat_map(|package| &package.binaries) {
        for (arch, facts) in binary.macos_slices() {
            if let Some(minimum) = facts.minimum {
                let known = oldest.entry(arch.as_str()).or_insert(minimum);
                *known = minimum.min(*known);
            }
        }
    }
    oldest
}

/// The programs of a package for macOS by architecture.
struct Programs<'a>(BTreeMap<&'a str, macos::Programs<'a>>);

impl<'a> Programs<'a> {
    fn of(package: &'a Package) -> Self {
        let mut all: BTreeMap<_, macos::Programs<'a>> = BTreeMap::new();
        for binary in &package.binaries {
            for (arch, facts) in binary.macos_slices() {
                if facts.program {
                    let programs = all.entry(arch.as_str()).or_default();
                    programs.add(binary.dir(), facts);
                }
            }
        }
        Self(all)
    }
}

fn surroundings<'a>(
    package: &'a Package,
    programs: &'a Programs<'a>,
    oldest: Option<Version>,
    libraries: &'a Dylibs<'a>,
    binary: &'a Binary,
    arch: &str,
) -> Surroundings<'a> {
    let programs = programs.0.get(arch);
    let is_program = binary.macos(arch).is_some_and(|facts| facts.program);
    Surroundings {
        dir: binary.dir(),
        promised: package
            .name
            .as_deref()
            .and_then(|name| macos::promised(name, arch))
            .map(|version| (version, Promise::Name))
            .or_else(|| {
                let mut dirs = binary.path.ancestors();
                let app = dirs.find_map(|dir| package.apps.get(dir))?;
                let is_main = is_program && binary.path == app.program;
                Some((macos::possible(app.oldest, arch), Promise::App { is_main }))
            }),
        usual: programs.and_then(|programs| programs.minimum).or(oldest),
        libraries,
        foreign_loader: !is_program
            && match package.host {
                // Extensions of Python have none, but it can load other packages first.
                Some(Host::Python) => package.needs_wheels,
                _ => programs.is_none(),
            },
        // Other programs do not help one that runs by itself.
        programs: programs.filter(|_| !is_program),
        loads_python: is_program && binary.folder.is_some(),
        package,
    }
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
        21 if data.get(5) == Some(&1) => "ppc64le".into(),
        22 => "s390x".into(),
        40 => "arm".into(),
        183 => "arm64".into(),
        243 => "riscv64".into(),
        258 => "loongarch64".into(),
        other => format!("elf-machine-{other}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leaves_out_packages_that_would_take_days() {
        let mut elf = [0; 64];
        elf[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        (elf[16], elf[18], elf[20], elf[52]) = (3, 62, 1, 64);
        let package = |name| Package::of_file(Binary::parse(Path::new(name), &elf).unwrap());
        let mut packages = [package("a.so"), package("b.so"), package("c.so")];
        assert!(packages[0].may_search(5_000_000));
        assert!(!packages[1].may_search(6_000_000));
        let mut failures = Vec::new();
        let reports = judge(&mut packages, &mut failures, &Options::default());
        let paths: Vec<_> = reports.iter().map(|report| &*report.path).collect();
        assert_eq!(paths, [Path::new("a.so"), Path::new("c.so")]);
        assert!(
            matches!(&failures[..], [(path, Error::Malformed(_))] if path == Path::new("b.so"))
        );
        // Those who compare the results with the files find the same number.
        assert_eq!(packages.map(|package| package.binaries.len()), [1, 0, 1]);
    }

    #[test]
    fn names_stay_one_word_in_a_shell() {
        let word = super::shell_word;
        assert_eq!(word("@loader_path/a-1.dylib"), "@loader_path/a-1.dylib");
        assert_eq!(word("a b"), "'a b'");
        assert_eq!(word("$(reboot);'`x`"), r"'$(reboot);'\''`x`'");
        assert_eq!(word(""), "''");
    }
}
