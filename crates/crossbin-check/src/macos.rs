// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::path::{Path, PathBuf};

use object::{
    Endianness, FileKind, macho,
    read::macho::{LoadCommandVariant, MachHeader},
};

use crate::{Error, Finding, Options, Report, Severity, Version, arch_name};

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

/// The load commands that decide whether the binary starts.
#[derive(Default)]
struct Commands {
    minimum: Option<Version>,
    /// Path and whether the binary tolerates its absence.
    dylibs: Vec<(String, bool)>,
    rpaths: Vec<String>,
    signed: bool,
}

pub(crate) fn check(
    data: &[u8],
    arch: &str,
    label: Option<String>,
    dir: &Path,
    options: &Options,
    report: &mut Report,
) -> Result<(), Error> {
    let commands = match FileKind::parse(data)? {
        FileKind::MachO32 => read::<macho::MachHeader32<Endianness>>(data)?,
        _ => read::<macho::MachHeader64<Endianness>>(data)?,
    };
    let mut add = |rule, severity, message, help| {
        report.findings.push(Finding {
            rule,
            severity,
            arch: label.clone(),
            message,
            help,
        });
    };

    match (commands.minimum, options.min_macos) {
        (Some(declared), Some(wanted)) if declared > wanted => add(
            "mac-min-version",
            Severity::Error,
            format!("requires macOS {declared}, but {wanted} has to work"),
            Some("set MACOSX_DEPLOYMENT_TARGET when building"),
        ),
        (Some(declared), None) => add(
            "mac-min-version",
            Severity::Info,
            format!("requires macOS {declared} or later"),
            None,
        ),
        (Some(_), Some(_)) => {}
        (None, _) => add(
            "mac-no-version",
            Severity::Warning,
            "does not say which macOS version it needs".into(),
            Some("pass -platform_version or -macosx_version_min to the linker"),
        ),
    }

    if arch == "arm64" && !commands.signed {
        add(
            "mac-unsigned",
            Severity::Error,
            "has no code signature; Apple silicon Macs refuse to run unsigned arm64 code".into(),
            Some("an ad-hoc signature is enough: `rcodesign sign FILE` works on Linux"),
        );
    }

    for (path, optional) in &commands.dylibs {
        let Some((rule, problem, help)) = judge_dylib(path, &commands.rpaths, dir) else {
            continue;
        };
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
        );
    }
    Ok(())
}

fn judge_dylib(
    path: &str,
    rpaths: &[String],
    dir: &Path,
) -> Option<(&'static str, String, &'static str)> {
    if is_system_path(path) {
        return None;
    }
    if let Some(file) = path.strip_prefix("@rpath/") {
        let found = rpaths.iter().any(|rpath| {
            let rpath = rpath.trim_end_matches('/');
            is_system_path(&format!("{rpath}/{file}"))
                || relative_to_binary(rpath, dir).is_some_and(|base| base.join(file).exists())
        });
        return (!found).then(|| {
            let problem = if rpaths.is_empty() {
                "the binary has no rpath to look it up in".to_owned()
            } else {
                format!("not found in any rpath ({})", rpaths.join(", "))
            };
            (
                "mac-missing-dylib",
                problem,
                "ship the library and add an rpath such as @executable_path/../lib",
            )
        });
    }
    if let Some(file) = relative_to_binary(path, dir) {
        return (!file.exists()).then(|| {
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

/// Libraries under these paths belong to macOS.
fn is_system_path(path: &str) -> bool {
    !path.contains("/../")
        && (path.starts_with("/usr/lib/") || path.starts_with("/System/Library/"))
}

/// Resolves `@executable_path` and `@loader_path`. They differ for libraries
/// that a program in another directory loads; the file's own directory is the
/// best guess there.
fn relative_to_binary(path: &str, dir: &Path) -> Option<PathBuf> {
    let rest = path
        .strip_prefix("@executable_path")
        .or_else(|| path.strip_prefix("@loader_path"))?;
    Some(dir.join(rest.trim_start_matches('/')))
}

fn read<Mach: MachHeader<Endian = Endianness>>(data: &[u8]) -> Result<Commands, Error> {
    let header = Mach::parse(data, 0)?;
    let endian = header.endian()?;
    let text = |raw: &[u8]| String::from_utf8_lossy(raw).into_owned();
    let mut found = Commands::default();
    let mut commands = header.load_commands(endian, data, 0)?;
    while let Some(command) = commands.next()? {
        match command.cmd() {
            macho::LC_CODE_SIGNATURE => found.signed = true,
            macho::LC_VERSION_MIN_MACOSX => {
                let minimum: &macho::VersionMinCommand<Endianness> = command.data()?;
                found.minimum = Some(version(minimum.version.get(endian)));
            }
            _ => {}
        }
        match command.variant()? {
            LoadCommandVariant::BuildVersion(build, _)
                if build.platform.get(endian) == macho::PLATFORM_MACOS =>
            {
                found.minimum = Some(version(build.minos.get(endian)));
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

fn version(found: macho::Version) -> Version {
    Version::new(
        found.major().into(),
        found.minor().into(),
        found.update().into(),
    )
}
