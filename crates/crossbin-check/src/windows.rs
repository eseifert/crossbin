// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::OnceLock,
};

use object::{
    FileKind, LittleEndian as LE, pe,
    read::pe::{
        ImageNtHeaders, ImageOptionalHeader, ImageThunkData, ImportTable, PeFile, PeFile32,
        PeFile64, ResourceDirectoryTable,
    },
};

use crate::{
    Assemblies, Binary, Error, Finding, Fix, Gap, Needs, Options, Report, Severity, Toolchain,
    Version, arch_name,
    host::Host,
    manifest::{self, Manifest},
    names::{self, Limit, Names, check_number},
    qt, shorten, toolchain,
};

pub(crate) fn arch(data: &[u8]) -> Option<String> {
    use object::Object;
    let arch = match FileKind::parse(data).ok()? {
        FileKind::Pe32 => PeFile32::parse(data).ok()?.architecture(),
        _ => PeFile64::parse(data).ok()?.architecture(),
    };
    Some(arch_name(arch))
}

/// What the file says about its needs.
pub(crate) struct Facts {
    /// The oldest Windows version according to the header.
    declared: Version,
    imports: Vec<Imported>,
    /// The linker's version. That of Visual C++ is also the one of the compiler.
    linker: Version,
    /// The version of the file, which only some have.
    version: Option<Version>,
    /// Runs as arm64 and as x86-64 code, as the DLLs of Windows on ARM do.
    pub hybrid: bool,
    /// Where the files begin that are packed into it, as installers have them.
    pub packed: Option<usize>,
    /// The names of the functions that others can use, if they are readable.
    exports: Option<Names>,
    pub unread_names: bool,
    /// Side-by-side assemblies that the manifest asks for, if there is one.
    pub assemblies: Option<Vec<String>>,
    /// A program rather than a library.
    pub program: bool,
    /// The version of x86-64 that a program in Go asks for.
    go_processor: Option<u32>,
}

struct Imported {
    dll: String,
    /// Names only; imports by number cannot be looked up.
    functions: Vec<String>,
    /// Loaded on first use, so a missing one does not stop the program from starting.
    delayed: bool,
}

pub(crate) const MISLEADING_NAME: &str = "win-misleading-name";

impl Facts {
    /// About how much memory it needs.
    pub fn size(&self) -> usize {
        let imports = self.imports.iter().map(|import| {
            size_of::<Imported>() + names::size(&import.functions) + names::size([&import.dll])
        });
        imports.sum::<usize>()
            + self.exports.as_ref().map_or(0, Names::size)
            + names::size(self.assemblies.iter().flatten())
    }

    /// The DLLs without which the file does not start.
    pub fn linked(&self) -> impl Iterator<Item = &str> {
        let imports = self.imports.iter().filter(|import| !import.delayed);
        imports.map(|import| &*import.dll)
    }
}

pub(crate) fn read(data: &[u8]) -> Result<Facts, Error> {
    let mut facts = match FileKind::parse(data)? {
        FileKind::Pe32 => read_file(&PeFile32::parse(data)?),
        _ => read_file(&PeFile64::parse(data)?),
    }?;
    facts.version = file_version(data);
    facts.go_processor = toolchain::go_processor(data);
    facts.packed = facts.packed.filter(|_| facts.program);
    Ok(facts)
}

fn read_file<Pe: ImageNtHeaders>(file: &PeFile<'_, Pe>) -> Result<Facts, Error> {
    let header = file.nt_headers().optional_header();
    let characteristics = file.nt_headers().file_header().characteristics.get(LE);
    let program = characteristics.0 & pe::IMAGE_FILE_DLL.0 == 0;
    let manifest = manifest(file, if program { 1 } else { 2 });
    let exports = exports(file).ok();
    Ok(Facts {
        go_processor: None,
        declared: Version::new(
            header.major_subsystem_version().into(),
            header.minor_subsystem_version().into(),
            0,
        ),
        imports: imports(file)?,
        linker: Version::new(
            header.major_linker_version().into(),
            header.minor_linker_version().into(),
            0,
        ),
        version: None,
        hybrid: is_hybrid(file).unwrap_or_default(),
        packed: packed_files(file),
        unread_names: exports.is_none(),
        exports,
        assemblies: manifest.map(|xml| Manifest::parse(xml).needs),
        program,
    })
}

/// `shipped` finds a DLL in the package, see [`crate::Dlls::find`].
/// `host` is the program that loads the libraries of the package.
pub(crate) fn judge<'a>(
    facts: &Facts,
    shipped: &dyn Fn(&str) -> Option<Vec<&'a Binary>>,
    host: Option<Host>,
    options: &Options,
    report: &mut Report,
) {
    let oldest = comparable(options.min_windows);
    if comparable(facts.declared) > oldest {
        report.findings.push(Finding {
            rule: "win-subsystem-version",
            severity: Severity::Error,
            arch: None,
            message: format!(
                "declares Windows {} as its minimum, newer than {oldest}",
                facts.declared
            ),
            functions: Vec::new(),
            help: Some("lower the version passed to the linker with /SUBSYSTEM"),
            fix: None,
        });
    }

    let go = facts.go_processor.unwrap_or(1);
    let too_new = toolchain::new_processor_for_go("win-cpu-too-new", go);
    report.findings.extend(too_new);

    let host = facts
        .imports
        .iter()
        .find_map(|import| Host::of_dll(&import.dll))
        .or(host)
        // A program in such a package runs on its own.
        .filter(|_| !facts.program);
    let mut undocumented = 0;
    let mut needs = Needs {
        windows: Some(comparable(facts.declared)),
        ..Needs::default()
    };
    for import in &facts.imports {
        if let Some(files) = shipped(&import.dll) {
            check_shipped(facts, import, &files, report);
            check_age(facts, import, &files, report);
            continue;
        }
        needs.libraries.insert(import.dll.clone());
        check_dll(import, host, report);
        let mut too_new: BTreeMap<Version, Vec<&str>> = BTreeMap::new();
        for function in &import.functions {
            let Some(version) = minimum_version(&import.dll, function) else {
                undocumented += 1;
                continue;
            };
            if version > oldest {
                too_new.entry(version).or_default().push(function);
            }
            if !import.delayed {
                needs.windows = needs.windows.max(Some(version));
            }
        }
        for (version, functions) in too_new {
            report.findings.push(Finding {
                rule: "win-api-too-new",
                severity: if import.delayed {
                    Severity::Warning
                } else {
                    Severity::Error
                },
                arch: None,
                message: format!(
                    "{} ({}) {} documented for Windows {version} and later, but {oldest} has to work",
                    functions.join(", "),
                    import.dll,
                    if functions.len() == 1 { "is" } else { "are" },
                ),
                functions: Vec::new(),
                help: Some(
                    "use an older function, or look it up at runtime with GetProcAddress. Raise --min-windows only if users do not need the old versions",
                ),
                fix: None,
            });
        }
    }
    report.needs.push(needs);
    if undocumented > 0 {
        report.not_checked.push(Gap::WindowsFunctions(undocumented));
    }
}

/// Reports programs that need a plugin of Qt. The package has none.
pub(crate) fn judge_qt<'a>(
    facts: &Facts,
    shipped: &dyn Fn(&str) -> Option<Vec<&'a Binary>>,
    report: &mut Report,
) {
    let starts = |import: &&Imported| import.functions.iter().any(|name| qt::starts(name));
    // Some programs only consist of a small launcher and a library.
    let Some(import) = facts.imports.iter().find(starts) else {
        return;
    };
    if qt::is_own(&report.path) {
        return;
    }
    // Otherwise Qt and its plugins come from somewhere else.
    if shipped(&import.dll).is_some_and(|files| !files.is_empty()) {
        report.findings.push(Finding {
            rule: "win-missing-qt-plugin",
            severity: Severity::Error,
            arch: None,
            message:
                "uses Qt, but the package has no platforms\\qwindows.dll, which Qt loads by itself"
                    .into(),
            functions: Vec::new(),
            help: Some("copy the plugins of Qt into the package"),
            fix: Some(Fix {
                toolchain: None,
                how: "this program of Qt copies them, along with all DLLs",
                line: "windeployqt FILE".into(),
            }),
        });
    }
}

/// Reports what the manifest asks for in vain, and what it lacks.
pub(crate) fn judge_manifest(facts: &Facts, assemblies: &Assemblies, report: &mut Report) {
    let missing = assemblies.missing.iter().filter(|name| {
        // These are in a directory of Windows itself.
        !name.starts_with("microsoft.windows.") && !name.starts_with("microsoft-windows-")
    });
    for name in missing {
        report.findings.push(Finding {
            rule: "win-missing-assembly",
            // The program that loads a library may have the assembly.
            severity: if facts.program {
                Severity::Error
            } else {
                Severity::Warning
            },
            arch: None,
            message: format!(
                "its manifest asks for the assembly {name}, which is neither in the package nor part of Windows"
            ),
            functions: Vec::new(),
            help: Some(if name.starts_with("microsoft.vc") {
                "install the Visual C++ Redistributable of that version, or build with a newer compiler"
            } else {
                "ship the directory of the assembly with its manifest, or remove it from the manifest of the program"
            }),
            fix: None,
        });
    }

    let new = (facts.imports.iter())
        .filter(|import| import.dll == "comctl32.dll" && !import.delayed)
        .flat_map(|import| &import.functions)
        .find(|name| NEW_CONTROLS.iter().any(|(_, new)| new == name));
    if let Some(function) = new
        && facts.program
        && !(assemblies.asked.iter()).any(|name| name == "microsoft.windows.common-controls")
    {
        report.findings.push(Finding {
            rule: "win-old-common-controls",
            severity: Severity::Error,
            arch: None,
            message: format!(
                "uses {function}, but has no manifest that asks for version 6 of comctl32.dll, and the usual one does not have it"
            ),
            functions: Vec::new(),
            help: Some("add a manifest that names Microsoft.Windows.Common-Controls"),
            fix: (report.toolchain == Some(Toolchain::VisualCpp)).then(|| Fix {
                toolchain: Some(Toolchain::VisualCpp),
                how: "pass this to the linker",
                line: "/MANIFEST:EMBED \"/MANIFESTDEPENDENCY:type='win32' name='Microsoft.Windows.Common-Controls' version='6.0.0.0' processorArchitecture='*' publicKeyToken='6595b64144ccf1df' language='*'\"".into(),
            }),
        });
    }
}

/// What only version 6 of `comctl32.dll` has, with the numbers by which
/// Microsoft's linker refers to these functions.
const NEW_CONTROLS: &[(u16, &str)] = &[
    (344, "TaskDialog"),
    (345, "TaskDialogIndirect"),
    (380, "LoadIconMetric"),
    (381, "LoadIconWithScaleDown"),
];

/// Turns the names of Windows versions and the numbers of their first releases
/// into the numbers that Microsoft's documentation uses.
pub(crate) fn comparable(version: Version) -> Version {
    match (version.major, version.minor, version.patch) {
        (5, 1, 0) => Version::new(5, 1, 2600),
        (6, 0, 0) => Version::new(6, 0, 6000),
        (6, 2, _) => Version::new(8, 0, 0),
        (6, 3, _) => Version::new(8, 1, 0),
        (7, 0, _) => Version::new(6, 1, 0),
        (10, 0, 0) => Version::new(10, 0, 10240),
        (11, 0, 0) => Version::new(10, 0, 22000),
        _ => version,
    }
}

/// Looks whether a DLL in the package fits. Several files can have the name,
/// because the program decides where Windows looks first. One has to fit.
fn check_shipped(facts: &Facts, import: &Imported, files: &[&Binary], report: &mut Report) {
    let dll = &import.dll;
    let Some(file) = files.first() else {
        return;
    };
    if facts.hybrid || files.iter().any(|f| f.windows().is_some_and(|f| f.hybrid)) {
        // Which half others get to see depends on the program.
        return;
    }
    let fits = |file: &&&Binary| file.identity.arches == report.identity.arches;
    let fitting: Vec<&Facts> = (files.iter().filter(fits))
        .filter_map(|file| file.windows())
        .collect();
    let (rule, message, help) = if fitting.is_empty() {
        let other = file.identity.arches.join(", ");
        (
            "win-wrong-architecture",
            format!("needs {dll}, but the one in the package is for {other}"),
            "ship the DLL for the same architecture",
        )
    } else {
        let missing = |function: &&String| {
            !fitting.iter().any(|facts| match &facts.exports {
                Some(exports) => exports.contains(function),
                None => true,
            })
        };
        let functions: Vec<&str> = (import.functions.iter())
            .filter(missing)
            .map(String::as_str)
            .collect();
        if functions.is_empty() {
            return;
        }
        (
            "win-missing-function",
            format!(
                "needs {} from {dll}, which the one in the package does not have",
                shorten(&functions)
            ),
            "ship the version of the DLL that the program was linked with",
        )
    };
    report.findings.push(Finding {
        rule,
        severity: if import.delayed {
            Severity::Warning
        } else {
            Severity::Error
        },
        arch: None,
        message,
        functions: Vec::new(),
        help: Some(help),
        fix: None,
    });
}

/// Microsoft wants the runtime to be at least as new as the compiler. Since
/// version 14.40, for example, programs crash with an older `msvcp140.dll` when
/// they use `std::mutex`.
fn check_age(facts: &Facts, import: &Imported, files: &[&Binary], report: &mut Report) {
    // The runtime for C needs less care, as other languages use it, too.
    if import.dll != "msvcp140.dll" || report.toolchain != Some(Toolchain::VisualCpp) {
        return;
    }
    let versions = files.iter().map(|file| file.windows()?.version);
    let Some(Some(newest)) = versions.max() else {
        return;
    };
    if newest < facts.linker {
        let compiler = format!("{}.{}", facts.linker.major, facts.linker.minor);
        report.findings.push(Finding {
            rule: "win-old-vc-runtime",
            severity: Severity::Warning,
            arch: None,
            message: format!(
                "was made with Visual C++ {compiler}, but msvcp140.dll in the package is version {}.{}",
                newest.major, newest.minor
            ),
            functions: Vec::new(),
            help: Some("ship the runtime that comes with the compiler, or a newer one"),
            fix: None,
        });
    }
}

fn check_dll(import: &Imported, host: Option<Host>, report: &mut Report) {
    let dll = import.dll.as_str();
    if is_part_of_windows(dll) {
        return;
    }
    if let Some(host) = host.filter(|host| host.provides(dll)) {
        // Nothing to report about the host's own DLL.
        if Host::of_dll(dll) != Some(host) {
            report.findings.push(Finding {
                rule: "win-host-runtime",
                severity: Severity::Info,
                arch: None,
                message: format!("needs {dll}, which {host} for Windows brings along"),
                functions: Vec::new(),
                help: None,
                fix: None,
            });
        }
        return;
    }
    let (rule, severity, problem, help) = if is_debug_runtime(dll) {
        (
            "win-debug-runtime",
            Severity::Error,
            "the debug C++ runtime, which exists only on developer machines and may not be shipped",
            Some("build in release mode"),
        )
    } else if is_vc_runtime(dll) {
        (
            "win-vc-runtime",
            Severity::Error,
            "the Visual C++ runtime, which a fresh Windows installation does not have",
            Some(if versioned(dll, "vcomp", &[""]) {
                "ship the DLL or the redistributable; this one cannot be linked statically"
            } else {
                "link it statically, or ship the DLL or the redistributable"
            }),
        )
    } else if is_mingw_runtime(dll) {
        (
            "win-mingw-runtime",
            Severity::Error,
            "a MinGW runtime library that is not next to the binary",
            Some("link it statically, or ship the DLL"),
        )
    } else {
        (
            "win-unknown-dll",
            Severity::Warning,
            "neither next to the binary nor known as part of Windows",
            Some("ship the DLL, or ignore this if another installer provides it"),
        )
    };
    let (severity, needs) = if import.delayed {
        (Severity::Warning, "loads on first use")
    } else {
        (severity, "needs")
    };
    report.findings.push(Finding {
        rule,
        severity,
        arch: None,
        message: format!("{needs} {dll}: {problem}"),
        functions: Vec::new(),
        help,
        fix: static_runtime(rule, dll, report),
    });
}

/// The setting that puts a runtime into the binary.
fn static_runtime(rule: &str, dll: &str, report: &Report) -> Option<Fix> {
    const VARIABLE: &str = "set this environment variable when building";
    let toolchain = report.toolchain?;
    // Only the arm64 version has a different name in Rust and here.
    let arch = match report.identity.arches.first()?.as_str() {
        "arm64" => "AARCH64".to_owned(),
        "i386" => "I686".to_owned(),
        other => other.to_ascii_uppercase(),
    };
    let (how, line) = match (rule, toolchain) {
        ("win-vc-runtime", _) if versioned(dll, "vcomp", &[""]) => return None,
        ("win-vc-runtime", Toolchain::Rust) => (
            VARIABLE,
            format!(
                "CARGO_TARGET_{arch}_PC_WINDOWS_MSVC_RUSTFLAGS=\"-C target-feature=+crt-static\""
            ),
        ),
        ("win-vc-runtime", Toolchain::VisualCpp) => (
            "pass this to CMake, or /MT to the compiler",
            "-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded".to_owned(),
        ),
        // The linker's own `-static` comes too late, because rustc asks for the
        // DLL right before the library. The crate `cc` reads this variable.
        ("win-mingw-runtime", Toolchain::Rust) if dll.starts_with("libstdc++") => (
            "set this environment variable when building, for C++ code compiled by the crate `cc`",
            format!(
                "CXXSTDLIB_{}_pc_windows_gnu=\"static=stdc++\"",
                arch.to_ascii_lowercase()
            ),
        ),
        ("win-mingw-runtime", Toolchain::Go) => (
            "build with this command",
            "go build -ldflags '-extldflags \"-static\"'".to_owned(),
        ),
        ("win-mingw-runtime", Toolchain::MinGw) => (
            "link with -static; many build systems take it from this variable",
            "LDFLAGS=\"-static\"".to_owned(),
        ),
        _ => return None,
    };
    Some(Fix {
        toolchain: Some(toolchain),
        how,
        line,
    })
}

/// Every part of the lists can be in a section of its own. delvewheel, for
/// example, puts longer names of DLLs wherever there is space.
fn imports<Pe: ImageNtHeaders>(file: &PeFile<'_, Pe>) -> Result<Vec<Imported>, Error> {
    let sections = file.section_table();
    // To find a place takes longer, the more sections there are. Real files have twenty.
    let search = sections.len() / 16;
    let mut limit = Limit::of(file.data());
    let name = |limit: &mut Limit, address: u32, start: usize| {
        limit.count_work(search)?;
        let data = sections.pe_data_at(file.data(), address);
        let name = data.and_then(|data| {
            let name = data.get(start..)?;
            name.get(..memchr::memchr(0, name)?)
        });
        let name = name.ok_or_else(|| Error::Malformed("no name for an import".into()))?;
        limit.count(name)?;
        Ok::<_, Error>(String::from_utf8_lossy(name).into_owned())
    };
    let mut add = |dll: u32, list: u32, delayed| {
        let dll = name(&mut limit, dll, 0)?.to_ascii_lowercase();
        let mut functions = Vec::new();
        let (data, start) = sections
            .pe_data_containing(file.data(), list)
            .ok_or_else(|| Error::Malformed("no list of functions for an import".into()))?;
        let mut thunks = ImportTable::new(data, start, list).thunks(list)?;
        while let Some(thunk) = thunks.next::<Pe>()? {
            if !thunk.is_ordinal() {
                // A number that helps to find the function comes first.
                functions.push(name(&mut limit, thunk.address(), 2)?);
                continue;
            }
            limit.count(&[])?;
            if dll == "comctl32.dll" {
                let mut known = NEW_CONTROLS.iter();
                let known = known.find(|(number, _)| *number == thunk.ordinal());
                functions.extend(known.map(|(_, name)| (*name).to_owned()));
            }
        }
        Ok::<_, Error>(Imported {
            dll,
            functions,
            delayed,
        })
    };
    let mut found = Vec::new();
    if let Some(table) = file.import_table()? {
        let mut descriptors = table.descriptors()?;
        while let Some(descriptor) = descriptors.next()? {
            // Some linkers leave the first list empty and only fill the second.
            let list = match descriptor.original_first_thunk.get(LE) {
                0 => descriptor.first_thunk.get(LE),
                address => address,
            };
            found.push(add(descriptor.name.get(LE), list, false)?);
            check_number(&found, "libraries")?;
        }
    }
    if let Some(table) = file.delay_load_import_table()? {
        let mut descriptors = table.descriptors()?;
        while let Some(descriptor) = descriptors.next()? {
            let list = descriptor.import_name_table_rva.get(LE);
            found.push(add(descriptor.dll_name_rva.get(LE), list, true)?);
            check_number(&found, "libraries")?;
        }
    }
    Ok(found)
}

/// Reads the first two numbers of the version.
fn file_version(data: &[u8]) -> Option<Version> {
    // `VS_FIXEDFILEINFO` begins with this number and the version of its format.
    const START: &[u8] = &[0xbd, 0x04, 0xef, 0xfe, 0, 0, 1, 0];
    let info = &data[memchr::memmem::find(data, START)?..];
    let number = |at| Some(u16::from_le_bytes([*info.get(at)?, *info.get(at + 1)?]));
    Some(Version::new(number(10)?.into(), number(8)?.into(), 0))
}

/// Returns the end of the program if an archive follows. That is how installers and
/// programs that unpack themselves are made.
fn packed_files<Pe: ImageNtHeaders>(file: &PeFile<'_, Pe>) -> Option<usize> {
    let ends = file.section_table().iter().map(|section| {
        let start = section.pointer_to_raw_data.get(LE);
        start.saturating_add(section.size_of_raw_data.get(LE)) as usize
    });
    let end = ends.max()?;
    let rest = file.data().get(end..)?;
    let start = &rest[..rest.len().min(1024)];
    // NSIS stores some numbers and 7-Zip its settings before the archive.
    let found = [&b"NullsoftInst"[..], b";!@Install@!UTF-8!"]
        .iter()
        .any(|text| memchr::memmem::find(start, text).is_some())
        // Inno Setup, cabinets as in WiX, 7-Zip, zip.
        || [&b"zlb\x1a"[..], b"MSCF\0\0\0\0", b"7z\xbc\xaf\x27\x1c", b"PK\x03\x04"]
            .iter()
            .any(|magic| start.starts_with(magic));
    found.then_some(end)
}

/// Only such files have a description of their second half.
fn is_hybrid<Pe: ImageNtHeaders>(file: &PeFile<'_, Pe>) -> Option<bool> {
    let directory = file.data_directory(pe::IMAGE_DIRECTORY_ENTRY_LOAD_CONFIG)?;
    let config = directory.data(file.data(), &file.section_table()).ok()?;
    // `CHPEMetadataPointer` in `IMAGE_LOAD_CONFIG_DIRECTORY64`. Processors with
    // 32 bits have no hybrids.
    let pointer = config
        .get(200..208)
        .filter(|_| file.nt_headers().is_type_64())?;
    Some(pointer.iter().any(|byte| *byte != 0))
}

/// Reads the manifest with this number from the resources. Windows takes the first
/// one for programs, and the second one for libraries.
fn manifest<'data, Pe: ImageNtHeaders>(
    file: &PeFile<'data, Pe>,
    number: u16,
) -> Option<&'data [u8]> {
    let sections = file.section_table();
    let resources = file
        .data_directories()
        .resource_directory(file.data(), &sections)
        .ok()??;
    let find = |table: ResourceDirectoryTable<'data>, number: Option<u16>| {
        let mut entries = table.entries.iter();
        let entry = entries.find(|entry| number.is_none() || entry.name_or_id().id() == number);
        entry?.data(resources).ok()
    };
    let kind = find(resources.root().ok()?, Some(pe::RT_MANIFEST))?.table()?;
    let entry = find(find(kind, Some(number))?.table()?, None)?.data()?;
    let data = sections.pe_data_at(file.data(), entry.offset_to_data.get(LE))?;
    let size = u64::from(entry.size.get(LE)).min(manifest::LARGEST);
    data.get(..size as usize)
}

fn exports<Pe: ImageNtHeaders>(file: &PeFile<'_, Pe>) -> Result<Names, Error> {
    let table = file.export_table()?;
    let names = table
        .iter()
        .flat_map(|table| (table.name_iter()).map(|(pointer, _)| table.name_from_pointer(pointer)));
    Names::collect(names, &mut Limit::of(file.data()))
}

/// Strips `prefix`, then accepts only version digits and a known suffix, so
/// that `vcruntime140_1.dll` matches but `msvcp-tools.dll` does not.
pub(crate) fn versioned(dll: &str, prefix: &str, suffixes: &[&str]) -> bool {
    dll.strip_suffix(".dll")
        .and_then(|stem| stem.strip_prefix(prefix))
        .map(|rest| rest.trim_start_matches(|c: char| c.is_ascii_digit()))
        .is_some_and(|rest| suffixes.contains(&rest))
}

fn is_vc_runtime(dll: &str) -> bool {
    versioned(dll, "vcruntime", &["", "_1", "_threads"])
        || versioned(
            dll,
            "msvcp",
            &["", "_1", "_2", "_atomic_wait", "_codecvt_ids"],
        )
        || versioned(dll, "msvcr", &[""])
        || versioned(dll, "concrt", &[""])
        || versioned(dll, "vcomp", &[""])
        || versioned(dll, "atl", &[""])
        || versioned(dll, "mfc", &["", "u"])
}

fn is_debug_runtime(dll: &str) -> bool {
    dll == "ucrtbased.dll"
        || versioned(dll, "vcruntime", &["d", "_1d", "_threadsd"])
        || versioned(
            dll,
            "msvcp",
            &["d", "_1d", "_2d", "d_atomic_wait", "d_codecvt_ids"],
        )
        || versioned(dll, "msvcr", &["d"])
        || versioned(dll, "concrt", &["d"])
        || versioned(dll, "vcomp", &["d"])
        || versioned(dll, "mfc", &["d", "ud"])
}

fn is_mingw_runtime(dll: &str) -> bool {
    [
        "libgcc_s_",
        "libstdc++-",
        "libwinpthread-",
        "libgomp-",
        "libssp-",
    ]
    .iter()
    .any(|prefix| dll.starts_with(prefix))
}

/// System libraries that the metadata does not mention, mostly because they
/// belong to the C library, COM or driver interfaces.
const OTHER_SYSTEM_DLLS: &[&str] = &[
    "atl.dll",
    "bcryptprimitives.dll",
    "combase.dll",
    "cryptbase.dll",
    "cryptdll.dll",
    "cryptsp.dll",
    "d3d10core.dll",
    "dinput.dll",
    "gdiplus.dll",
    "hal.dll",
    "iertutil.dll",
    "kernelbase.dll",
    "lz32.dll",
    "mlang.dll",
    "msacm32.drv",
    "msasn1.dll",
    "msctf.dll",
    "msftedit.dll",
    "mshtml.dll",
    "msls31.dll",
    "msvcirt.dll",
    "msvcrt.dll",
    "netutils.dll",
    "nsi.dll",
    "ntdll.dll",
    "ntoskrnl.exe",
    "odbccp32.dll",
    "opengl32.dll",
    "powrprof.dll",
    "profapi.dll",
    "psapi.dll",
    "riched20.dll",
    "riched32.dll",
    "rpcrt4.dll",
    "samlib.dll",
    "sechost.dll",
    "security.dll",
    "sfc_os.dll",
    "shcore.dll",
    "shfolder.dll",
    "srvcli.dll",
    "sxs.dll",
    "twinapi.appcore.dll",
    "ucrtbase.dll",
    "url.dll",
    "win32u.dll",
    "windows.storage.dll",
    "windowscodecsext.dll",
    "winspool.drv",
    "winsqlite3.dll",
    "winsta.dll",
    "wintypes.dll",
    "wkscli.dll",
    "wmphoto.dll",
    "wsock32.dll",
    "xinput9_1_0.dll",
];

fn is_part_of_windows(dll: &str) -> bool {
    is_api_set(dll) || OTHER_SYSTEM_DLLS.contains(&dll) || apis().dlls.contains(dll)
}

/// Virtual DLL names that Windows redirects to the real ones.
fn is_api_set(dll: &str) -> bool {
    dll.starts_with("api-ms-win-") || dll.starts_with("ext-ms-")
}

struct Apis {
    dlls: HashSet<&'static str>,
    by_dll: HashMap<(&'static str, &'static str), Version>,
    /// Oldest version over all DLLs, for functions imported through an API set.
    by_name: HashMap<&'static str, Version>,
}

fn apis() -> &'static Apis {
    static APIS: OnceLock<Apis> = OnceLock::new();
    APIS.get_or_init(|| {
        let mut apis = Apis {
            dlls: HashSet::new(),
            by_dll: HashMap::new(),
            by_name: HashMap::new(),
        };
        let table = include_str!("../data/win32-api-versions.tsv");
        for line in table.lines().filter(|line| !line.starts_with('#')) {
            let mut columns = line.split('\t');
            let (Some(dll), Some(version), Some(functions)) =
                (columns.next(), columns.next(), columns.next())
            else {
                continue;
            };
            apis.dlls.insert(dll);
            let Ok(version) = version.parse::<Version>() else {
                continue;
            };
            for function in functions.split(' ') {
                apis.by_dll.insert((dll, function), version);
                apis.by_name
                    .entry(function)
                    .and_modify(|known| *known = version.min(*known))
                    .or_insert(version);
            }
        }
        apis
    })
}

fn minimum_version(dll: &str, function: &str) -> Option<Version> {
    let apis = apis();
    let through_api_set = || {
        is_api_set(dll)
            .then(|| apis.by_name.get(function))
            .flatten()
    };
    apis.by_dll
        .get(&(dll, function))
        .or_else(through_api_set)
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_runtimes_apart() {
        for dll in [
            "vcruntime140.dll",
            "vcruntime140_1.dll",
            "msvcp140.dll",
            "msvcr120.dll",
            "mfc140u.dll",
        ] {
            assert!(is_vc_runtime(dll) && !is_debug_runtime(dll), "{dll}");
        }
        for dll in [
            "vcruntime140d.dll",
            "ucrtbased.dll",
            "msvcp140d.dll",
            "vcruntime140_1d.dll",
        ] {
            assert!(is_debug_runtime(dll) && !is_vc_runtime(dll), "{dll}");
        }
        for dll in [
            "msvcrt.dll",
            "ucrtbase.dll",
            "msvcp-tools.dll",
            "kernel32.dll",
        ] {
            assert!(!is_vc_runtime(dll) && !is_debug_runtime(dll), "{dll}");
        }
    }

    #[test]
    fn knows_when_apis_appeared() {
        let version = |dll, function| minimum_version(dll, function).map(|v| v.to_string());
        assert_eq!(
            version("kernel32.dll", "SetThreadDescription").as_deref(),
            Some("10.0.14393")
        );
        assert_eq!(
            version("kernel32.dll", "CreateFileW").as_deref(),
            Some("5.1.2600")
        );
        // Through an API set the DLL name says nothing, so the function name decides.
        assert_eq!(
            version("api-ms-win-core-file-l1-1-0.dll", "CreateFileW").as_deref(),
            Some("5.1.2600")
        );
        assert_eq!(version("other.dll", "CreateFileW"), None);
    }

    #[test]
    fn knows_the_system_dlls_real_programs_use() {
        for dll in [
            "kernel32.dll",
            "ws2_32.dll",
            "advapi32.dll",
            "ntdll.dll",
            "msvcrt.dll",
            "user32.dll",
            "api-ms-win-crt-runtime-l1-1-0.dll",
            "bcryptprimitives.dll",
            "ole32.dll",
            "crypt32.dll",
        ] {
            assert!(is_part_of_windows(dll), "{dll}");
        }
        assert!(!is_part_of_windows("sqlite3.dll"));
    }
}
