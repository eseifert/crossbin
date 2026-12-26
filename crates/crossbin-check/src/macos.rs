// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::path::{Path, PathBuf};

use object::{
    Endianness, FileKind, macho,
    read::macho::{CodeSignature, LoadCommandVariant, MachHeader},
};
use sha2::{Digest, Sha256};

use crate::{
    Error, Finding, Fix, Options, Report, Severity, Toolchain, Version, arch_name, package::Package,
};

pub(crate) fn arch(data: &[u8]) -> Result<String, Error> {
    use object::{
        Object,
        read::macho::{MachOFile32, MachOFile64},
    };
    Ok(arch_name(match FileKind::parse(data)? {
        FileKind::MachO32 => MachOFile32::<Endianness>::parse(data)?.architecture(),
        _ => MachOFile64::<Endianness>::parse(data)?.architecture(),
    }))
}

/// The parts of the header that decide whether the binary starts.
#[derive(Default)]
pub(crate) struct Facts {
    pub minimum: Option<Version>,
    sdk: Option<Version>,
    /// Path and whether the binary tolerates its absence.
    dylibs: Vec<(String, bool)>,
    rpaths: Vec<String>,
    signature: Signature,
    /// A program rather than a library.
    pub program: bool,
}

#[derive(Default, PartialEq, Eq)]
enum Signature {
    #[default]
    Missing,
    /// Whether a certificate or somebody's trust is behind it, is unknown.
    Present,
    /// The file has changed since.
    Outdated,
}

/// What the rest of the package tells about a binary.
pub(crate) struct Surroundings<'a> {
    pub dir: &'a Path,
    /// Programs that may load this library, with their directories.
    pub programs: Vec<(&'a Path, &'a Facts)>,
    pub package: &'a Package,
    /// The version that the package promises, and where it does so.
    pub promised: Option<(Version, Promise)>,
    /// The version from which on comparable binaries work.
    pub usual: Option<Version>,
}

#[derive(Clone, Copy)]
pub(crate) enum Promise {
    /// The name of the package.
    Name,
    /// `Info.plist` in the app.
    App,
}

pub(crate) fn judge(
    facts: &Facts,
    arch: &str,
    label: Option<String>,
    around: &Surroundings<'_>,
    options: &Options,
    report: &mut Report,
) {
    let toolchain = report.toolchain;
    let twice = (facts.rpaths.iter().enumerate())
        .find(|(index, rpath)| facts.rpaths[..*index].contains(rpath));
    let mut add = |rule, severity, message, help, fix| {
        report.findings.push(Finding {
            rule,
            severity,
            arch: label.clone(),
            message,
            help,
            fix,
        });
    };

    if let Some(declared) = facts.minimum {
        if let Some((severity, wanted, but)) = compare(declared, facts.sdk, arch, around, options) {
            let message = format!("requires macOS {declared}, {but}");
            let (help, fix) = if toolchain == Some(Toolchain::Go) {
                let help = "the version of Go decides this, unless cgo links the program";
                (help, None)
            } else {
                let fix = Fix {
                    toolchain: None,
                    how: "set this environment variable when building",
                    line: format!("MACOSX_DEPLOYMENT_TARGET=\"{wanted}\""),
                };
                let help = match around.promised {
                    Some((_, Promise::App)) => {
                        "choose the oldest version when building, or raise LSMinimumSystemVersion"
                    }
                    _ => "choose the oldest version when building",
                };
                (help, Some(fix))
            };
            add("mac-min-version", severity, message, Some(help), fix);
        } else if options.min_macos.is_none() {
            let message = format!("requires macOS {declared} or later");
            add("mac-min-version", Severity::Info, message, None, None);
        }
    } else {
        add(
            "mac-no-version",
            Severity::Warning,
            "does not say which macOS version it needs".into(),
            Some("pass -platform_version or -macosx_version_min to the linker"),
            None,
        );
    }

    let sign = || Fix {
        toolchain: None,
        how: "run this as the last step, or `codesign -f -s - FILE` on macOS",
        line: "rcodesign sign FILE".into(),
    };
    match facts.signature {
        Signature::Missing if arch == "arm64" => add(
            "mac-unsigned",
            Severity::Error,
            "has no code signature; Apple silicon Macs refuse to run unsigned arm64 code".into(),
            Some("a signature without a certificate is enough"),
            Some(sign()),
        ),
        Signature::Outdated => {
            // Macs with Intel processors only look closer at some programs.
            let (severity, consequence) = if arch == "arm64" {
                (Severity::Error, "Apple silicon Macs stop such code")
            } else {
                (Severity::Warning, "macOS may stop it")
            };
            add(
                "mac-broken-signature",
                severity,
                format!("was changed after it was signed; {consequence}"),
                Some("sign it after the last change; not every tool does that by itself"),
                Some(sign()),
            );
        }
        Signature::Missing | Signature::Present => {}
    }

    // macOS 15 and later. The first builds only refuse it from this SDK on, and
    // later ones only from newer SDKs on.
    if let Some((_, rpath)) = twice
        && facts.sdk.is_some_and(|sdk| sdk.major >= 15)
    {
        add(
            "mac-duplicate-rpath",
            Severity::Error,
            format!("has the rpath {rpath} more than once, which macOS 15 and later may refuse"),
            Some("pass each rpath to the linker only once"),
            Some(Fix {
                toolchain: None,
                how: "or run this for the file before you sign it, which removes one of them",
                line: format!("install_name_tool -delete_rpath {rpath} FILE"),
            }),
        );
    }

    for (path, optional) in &facts.dylibs {
        let Some((rule, problem, mut help)) = judge_dylib(path, facts, around) else {
            continue;
        };
        let fix = elsewhere(path, arch, around).map(|place| {
            help = "the package has this library, but in another place";
            Fix {
                toolchain: None,
                how: "run this for the file, or llvm-install-name-tool on Linux, before you sign it",
                line: format!("install_name_tool -change {path} {place} FILE"),
            }
        });
        let severity = if *optional {
            Severity::Warning
        } else {
            Severity::Error
        };
        add(
            rule,
            severity,
            format!("needs {path}: {problem}"),
            Some(help),
            fix,
        );
    }
}

/// Nothing older than macOS 11 exists for Apple silicon, so whoever asks for
/// 10.15 can only mean the part for Intel.
pub(crate) fn possible(version: Version, arch: &str) -> Version {
    if arch == "arm64" {
        version.max(Version::new(11, 0, 0))
    } else {
        version
    }
}

/// Decides whether a version is higher than it should be. If so, returns the
/// version that it should be, and the reason.
fn compare(
    declared: Version,
    sdk: Option<Version>,
    arch: &str,
    around: &Surroundings<'_>,
    options: &Options,
) -> Option<(Severity, Version, String)> {
    let wanted = options.min_macos.map(|version| possible(version, arch));
    match (wanted, around.promised, around.usual) {
        (Some(wanted), ..) if declared > wanted => {
            Some((Severity::Error, wanted, format!("but {wanted} has to work")))
        }
        (_, Some((promised, by)), _) if declared > promised => Some((
            Severity::Error,
            promised,
            match by {
                Promise::Name => format!("but the name of the package promises {promised}"),
                Promise::App => format!("but Info.plist of the app promises {promised}"),
            },
        )),
        // Somebody has decided about the version.
        (Some(_), ..) | (_, Some(_), _) => None,
        // 10.12 and 10.13 are close enough to live side by side.
        (.., Some(usual)) if declared.major > usual.major => Some((
            Severity::Warning,
            usual,
            format!("while others here work from {usual} on"),
        )),
        // Compilers choose the version of the SDK if nobody tells them another.
        // Nothing older than 11 exists for Apple silicon.
        _ if declared.major > 11 && sdk.is_some_and(|sdk| sdk.major == declared.major) => Some((
            Severity::Warning,
            Version::new(11, 0, 0),
            "the version of the SDK, which may not be intended".into(),
        )),
        _ => None,
    }
}

fn judge_dylib(
    path: &str,
    facts: &Facts,
    around: &Surroundings<'_>,
) -> Option<(&'static str, String, &'static str)> {
    if is_system_path(path) {
        return None;
    }
    if let Some(file) = path.strip_prefix("@rpath/") {
        // The rpaths of the program apply to the libraries that it loads, too.
        let rpaths: Vec<(&Path, &str)> = [(around.dir, facts)]
            .iter()
            .chain(&around.programs)
            .flat_map(|(dir, facts)| facts.rpaths.iter().map(|rpath| (*dir, rpath.as_str())))
            .collect();
        let found = rpaths.iter().any(|(dir, rpath)| {
            let rpath = rpath.trim_end_matches('/');
            is_system_path(&format!("{rpath}/{file}"))
                || resolve(rpath, dir, around)
                    .iter()
                    .any(|base| around.package.exists(&base.join(file)))
        });
        return (!found).then(|| {
            let problem = if rpaths.is_empty() {
                "the binary has no rpath to look it up in".to_owned()
            } else {
                // Programs of a package often have the same.
                let mut tried: Vec<&str> = Vec::new();
                for (_, rpath) in &rpaths {
                    if !tried.contains(rpath) {
                        tried.push(rpath);
                    }
                }
                format!("not found in any rpath ({})", tried.join(", "))
            };
            (
                "mac-missing-dylib",
                problem,
                "ship the library and add an rpath such as @executable_path/../lib",
            )
        });
    }
    let places = resolve(path, around.dir, around);
    if !places.is_empty() {
        let found = places.iter().any(|file| around.package.exists(file));
        return (!found).then(|| {
            (
                "mac-missing-dylib",
                "not where the binary expects it".to_owned(),
                "ship the library along with the binary",
            )
        });
    }
    Some((
        "mac-foreign-dylib",
        "this path exists only where the library was installed separately, for example by Homebrew"
            .to_owned(),
        "link it statically, or ship it and rewrite the path with install_name_tool",
    ))
}

/// Where the package has a library that is not where the binary looks for it.
fn elsewhere(path: &str, arch: &str, around: &Surroundings<'_>) -> Option<String> {
    let name = Path::new(path).file_name()?;
    let library = around.package.binaries.iter().find(|other| {
        other.path.file_name() == Some(name)
            && other.macos(arch).is_some_and(|facts| !facts.program)
    })?;
    // From the directory of the binary up to the first one that both share.
    let up = (around.dir.ancestors())
        .position(|dir| !dir.as_os_str().is_empty() && library.path.starts_with(dir))?;
    let shared = around.dir.ancestors().nth(up)?;
    let down = library.path.strip_prefix(shared).ok()?;
    let mut path = "@loader_path".to_owned() + &"/..".repeat(up);
    for part in down {
        path = path + "/" + &part.to_string_lossy();
    }
    Some(path)
}

/// Libraries under these paths belong to macOS.
fn is_system_path(path: &str) -> bool {
    !path.contains("/../")
        && (path.starts_with("/usr/lib/") || path.starts_with("/System/Library/"))
}

/// Resolves `@loader_path` and `@executable_path`, which a binary in `dir` uses.
/// Without a program in the package, its directory is the best guess for both.
fn resolve(path: &str, dir: &Path, around: &Surroundings<'_>) -> Vec<PathBuf> {
    let below = |dir: &Path, rest: &str| dir.join(rest.trim_start_matches('/'));
    if let Some(rest) = path.strip_prefix("@loader_path") {
        vec![below(dir, rest)]
    } else if let Some(rest) = path.strip_prefix("@executable_path") {
        let programs = around.programs.iter().map(|(dir, _)| *dir);
        [dir]
            .into_iter()
            .chain(programs)
            .map(|dir| below(dir, rest))
            .collect()
    } else {
        Vec::new()
    }
}

/// The version in the name of a Python wheel, as in `macosx_11_0_arm64`.
pub(crate) fn promised(package: &str, arch: &str) -> Option<Version> {
    let platforms = package.strip_suffix(".whl")?.rsplit('-').next()?;
    platforms
        .split('.')
        .filter_map(|platform| {
            let mut parts = platform.strip_prefix("macosx_")?.splitn(3, '_');
            let major = parts.next()?.parse().ok()?;
            let minor = parts.next()?.parse().ok()?;
            let version = Version::new(major, minor, 0);
            match parts.next()? {
                "universal2" => Some(possible(version, arch)),
                other => (other == arch).then_some(version),
            }
        })
        .min()
}

pub(crate) fn read(data: &[u8]) -> Result<Facts, Error> {
    match FileKind::parse(data)? {
        FileKind::MachO32 => read_file::<macho::MachHeader32<Endianness>>(data),
        _ => read_file::<macho::MachHeader64<Endianness>>(data),
    }
}

fn read_file<Mach: MachHeader<Endian = Endianness>>(data: &[u8]) -> Result<Facts, Error> {
    let header = Mach::parse(data, 0)?;
    let endian = header.endian()?;
    let text = |raw: &[u8]| String::from_utf8_lossy(raw).into_owned();
    let kind = header.filetype(endian);
    if ![macho::MH_EXECUTE, macho::MH_DYLIB, macho::MH_BUNDLE].contains(&kind) {
        // Object files and debug symbols, which nobody loads.
        return Err(Error::Unsupported);
    }
    let mut found = Facts {
        program: kind == macho::MH_EXECUTE,
        ..Facts::default()
    };
    let mut commands = header.load_commands(endian, data, 0)?;
    while let Some(command) = commands.next()? {
        match command.cmd() {
            macho::LC_CODE_SIGNATURE => {
                let place: &macho::LinkeditDataCommand<Endianness> = command.data()?;
                found.signature = match place.code_signature(endian, data) {
                    Ok(signature) if is_outdated(&signature, data) => Signature::Outdated,
                    _ => Signature::Present,
                };
            }
            macho::LC_VERSION_MIN_MACOSX => {
                let minimum: &macho::VersionMinCommand<Endianness> = command.data()?;
                found.minimum = Some(version(minimum.version.get(endian)));
                found.sdk = Some(version(minimum.sdk.get(endian)));
            }
            _ => {}
        }
        match command.variant()? {
            LoadCommandVariant::BuildVersion(build, _)
                if build.platform.get(endian) == macho::PLATFORM_MACOS =>
            {
                found.minimum = Some(version(build.minos.get(endian)));
                found.sdk = Some(version(build.sdk.get(endian)));
            }
            LoadCommandVariant::Dylib(dylib) => {
                let path = text(command.string(endian, dylib.dylib.name)?);
                found
                    .dylibs
                    .push((path, command.cmd() == macho::LC_LOAD_WEAK_DYLIB));
            }
            LoadCommandVariant::Rpath(rpath) => {
                found.rpaths.push(text(command.string(endian, rpath.path)?));
            }
            _ => {}
        }
    }
    Ok(found)
}

/// Compares the file with the hashes of its pages in the signature.
fn is_outdated(signature: &CodeSignature<'_>, data: &[u8]) -> bool {
    signature.blobs().flatten().any(|blob| {
        let Ok(Some(directory)) = blob.code_directory() else {
            return false;
        };
        let header = directory.header();
        // Only signatures for very old systems do without.
        if header.hash_type != macho::CS_HASHTYPE_SHA256 {
            return false;
        }
        let limit = usize::try_from(directory.code_limit());
        let Some(code) = limit.ok().and_then(|limit| data.get(..limit)) else {
            return true;
        };
        let page = match header.page_size {
            // One hash for everything.
            0 => code.len().max(1),
            power => 1 << power.min(31),
        };
        let mut pages = (0..).zip(code.chunks(page));
        pages.any(|(index, page)| {
            directory
                .code_hash(index)
                .is_ok_and(|hash| Sha256::digest(page)[..] != *hash)
        })
    })
}

fn version(found: macho::Version) -> Version {
    Version::new(
        found.major().into(),
        found.minor().into(),
        found.update().into(),
    )
}
