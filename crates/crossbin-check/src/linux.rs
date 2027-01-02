// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What keeps programs and libraries from starting on Linux.

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
};

use memchr::memmem;
use object::{
    Endianness, FileKind, StringTable, elf,
    read::elf::{Dyn, FileHeader, NoteIterator, ProgramHeader, Sym},
};

use crate::{
    Binary, Error, Finding, Fix, Format, Gap, Needs, Options, Report, Severity, Toolchain, Version,
    distributions,
    host::Host,
    jemalloc,
    names::{self, Limit, check_number},
    package::{Package, normalize},
    qt, toolchain,
};

/// The parts of the file that decide whether it starts.
#[derive(Default)]
pub(crate) struct Facts {
    /// A program rather than a library.
    pub program: bool,
    /// The file that loads the program and its libraries.
    interpreter: Option<String>,
    /// The name under which others ask for this library.
    soname: Option<String>,
    /// The libraries without which it does not start.
    pub needed: Vec<String>,
    /// Where it looks for them.
    rpaths: Vec<String>,
    wanted: Vec<Wanted>,
    /// The versions that a library offers. Empty if it does not use any.
    offers: HashSet<String>,
    /// It asks for a stack that can contain code.
    executable_stack: bool,
    /// The largest memory pages that it works with.
    largest_page: u64,
    /// The same for the parts that are empty in the file, which not everything reads.
    largest_empty_page: u64,
    /// The same for jemalloc, if it is inside.
    allocator_page: Option<u64>,
    /// The version of x86-64 that a program in Go asks for.
    go_processor: Option<u32>,
    /// What the file says about them.
    alignment: u64,
    /// What the processor must have, as bits of `GNU_PROPERTY_X86_ISA_1_NEEDED`.
    instructions: Option<u32>,
    starts_qt: bool,
    /// It is the beginning of an AppImage, with the files behind it.
    app_image: bool,
    /// It loads the second version of FUSE by itself.
    loads_fuse2: bool,
    /// Another system than Linux.
    system: Option<&'static str>,
}

/// A version of a library that must be there.
struct Wanted {
    library: String,
    version: String,
    /// Some of the functions that need it, and how many there are.
    functions: Vec<String>,
    count: usize,
}

impl Facts {
    /// About how much memory it needs.
    pub fn size(&self) -> usize {
        let wanted = self.wanted.iter().map(|wanted| {
            size_of::<Wanted>()
                + names::size(&wanted.functions)
                + names::size([&wanted.library, &wanted.version])
        });
        wanted.sum::<usize>()
            + names::size(&self.needed)
            + names::size(&self.rpaths)
            + names::size(&self.offers)
    }
}

const NAMED: usize = 3;

pub(crate) const MISLEADING_NAME: &str = "linux-misleading-name";
pub(crate) const NOT_EXECUTABLE: &str = "linux-not-executable";

pub(crate) fn read(data: &[u8]) -> Result<Facts, Error> {
    match FileKind::parse(data)? {
        FileKind::Elf32 => read_file::<elf::FileHeader32<Endianness>>(data),
        _ => read_file::<elf::FileHeader64<Endianness>>(data),
    }
}

fn read_file<Elf: FileHeader<Endian = Endianness>>(data: &[u8]) -> Result<Facts, Error> {
    let header = Elf::parse(data)?;
    let endian = header.endian()?;
    let kind = header.e_type(endian);
    if ![elf::ET_EXEC, elf::ET_DYN].contains(&kind) {
        // Object files and memory dumps, which nobody starts.
        return Err(Error::Unsupported);
    }
    let segments = header.program_headers(endian, data)?;
    let text = |raw: &[u8]| String::from_utf8_lossy(raw).into_owned();
    let mut found = Facts::default();
    let (mut largest_page, mut alignment) = (u64::MAX, u64::MAX);
    let mut largest_empty_page = u64::MAX;
    let mut dynamics = None;
    let mut stack = None;
    let mut parts = Vec::new();
    for segment in segments {
        match segment.p_type(endian) {
            // Linux takes the first one, too.
            elf::PT_INTERP if found.interpreter.is_none() => {
                found.interpreter = segment.interpreter(endian, data)?.map(text);
            }
            elf::PT_DYNAMIC => dynamics = segment.dynamic(endian, data)?,
            elf::PT_GNU_STACK => {
                stack = Some(segment.p_flags(endian).0 & elf::PF_X.0 != 0);
            }
            // glibc takes the first one, too.
            elf::PT_GNU_PROPERTY if found.instructions.is_none() => {
                found.instructions = needed_instructions::<Elf>(segment, endian, data);
            }
            elf::PT_LOAD => {
                // The place in the page has to be the same in the file and in memory.
                let start: u64 = segment.p_vaddr(endian).into();
                let distance = start.abs_diff(segment.p_offset(endian).into());
                let page = 1_u64.checked_shl(distance.trailing_zeros());
                let page = page.unwrap_or(u64::MAX);
                if segment.p_filesz(endian).into() == 0 {
                    largest_empty_page = largest_empty_page.min(page);
                } else {
                    largest_page = largest_page.min(page);
                }
                alignment = alignment.min(segment.p_align(endian).into());
                parts.push(jemalloc::Part {
                    address: start,
                    data: segment.data(endian, data).unwrap_or_default(),
                    is_code: segment.p_flags(endian).0 & elf::PF_X.0 != 0,
                });
            }
            _ => {}
        }
    }
    let is_x86 = [elf::EM_386, elf::EM_X86_64].contains(&header.e_machine(endian));
    // Without the entry, the old rules of the processor count.
    found.executable_stack = stack.unwrap_or(is_x86);
    // For others, the number has another meaning.
    found.instructions = found.instructions.filter(|_| is_x86);
    found.app_image = matches!(data.get(8..11), Some([b'A', b'I', 1 | 2]));
    found.loads_fuse2 = found.app_image && memmem::find(data, b"libfuse.so.2\0").is_some();
    found.program = kind == elf::ET_EXEC || found.interpreter.is_some();
    found.largest_page = largest_page;
    found.largest_empty_page = largest_empty_page;
    if header.e_machine(endian) == elf::EM_AARCH64 && header.is_little_endian() {
        found.allocator_page = jemalloc::largest_page(&parts);
    }
    found.go_processor = toolchain::go_processor(data);
    found.alignment = alignment;

    // The loader finds everything through this table. Files with debug symbols
    // only have an empty place for it.
    let Some(dynamics) = dynamics.filter(|entries| {
        let first = entries.first().map(|entry| entry.tag(endian));
        first.is_none_or(|tag| tag != elf::DT_NULL)
    }) else {
        if kind == elf::ET_DYN && dynamics.is_some() {
            return Err(Error::Unsupported);
        }
        return Ok(found);
    };
    let table = |address: u64| {
        let mut parts = segments.iter();
        let part = parts.find_map(|segment| {
            if segment.p_type(endian) != elf::PT_LOAD {
                return None;
            }
            let place = address.checked_sub(segment.p_vaddr(endian).into())?;
            if place >= segment.p_filesz(endian).into() {
                return None;
            }
            // After patchelf, a table can go on in the next part.
            let place = place.checked_add(segment.p_offset(endian).into())?;
            data.get(usize::try_from(place).ok()?..)
        });
        part.ok_or_else(|| Error::Malformed("a table is outside of the file".into()))
    };
    let mut values: HashMap<elf::DynamicTag, u64> = HashMap::new();
    let entries = (dynamics.iter()).take_while(|entry| entry.tag(endian) != elf::DT_NULL);
    for entry in entries.clone() {
        values.entry(entry.tag(endian)).or_insert(entry.val(endian));
    }
    // The loader ends without its names, for example after an old version of UPX
    // packed the list.
    let bad = || Error::Malformed("the list for the loader is damaged".into());
    let strings = table(*values.get(&elf::DT_STRTAB).ok_or_else(bad)?)?;
    let strings: StringTable<'_> = StringTable::new(strings);
    let mut limit = Limit::of(data);
    let mut string = |offset: u64| -> Result<String, Error> {
        let offset = u32::try_from(offset).unwrap_or(u32::MAX);
        let name = strings.get(offset);
        let name = name.map_err(|()| Error::Malformed("a name is outside of its table".into()))?;
        limit.count(name)?;
        Ok(text(name))
    };
    for entry in entries {
        let value = entry.val(endian);
        match entry.tag(endian) {
            elf::DT_NEEDED => found.needed.push(string(value)?),
            elf::DT_SONAME => found.soname = Some(string(value)?),
            elf::DT_RPATH | elf::DT_RUNPATH => {
                let paths = string(value)?;
                let paths = paths.split(':').map(str::to_owned);
                found.rpaths.extend(paths);
            }
            _ => {}
        }
    }
    check_number(&found.needed, "libraries")?;
    check_number(&found.rpaths, "rpaths")?;
    if let Some(flags) = values.get(&elf::DT_FLAGS_1) {
        found.program |= flags & elf::DF_1_PIE.0 != 0;
    }
    // The C library can be started like a program, but it is a library.
    found.program &= found.soname.is_none();

    let mut numbers = HashMap::new();
    if let Some(address) = values.get(&elf::DT_VERNEED) {
        let part = table(*address)?;
        let mut at = 0;
        for _ in 0..values.get(&elf::DT_VERNEEDNUM).copied().unwrap_or(0) {
            let need: &elf::Verneed<Endianness> = record(part, at)?;
            let mut other = at.saturating_add(need.vn_aux.get(endian) as usize);
            for _ in 0..need.vn_cnt.get(endian) {
                let version: &elf::Vernaux<Endianness> = record(part, other)?;
                let name = string(version.vna_name.get(endian).into())?;
                // The program checks by itself whether these are there.
                if version.vna_flags.get(endian).0 & elf::VER_FLG_WEAK.0 == 0 {
                    numbers.insert(version.vna_other.get(endian).0, found.wanted.len());
                    found.wanted.push(Wanted {
                        // Read again, so that the limit counts each copy.
                        library: string(need.vn_file.get(endian).into())?,
                        version: name,
                        functions: Vec::new(),
                        count: 0,
                    });
                }
                other = other.saturating_add(version.vna_next.get(endian) as usize);
            }
            match need.vn_next.get(endian) {
                0 => break,
                next => at = at.saturating_add(next as usize),
            }
        }
    }
    if let Some(address) = values.get(&elf::DT_VERDEF) {
        let part = table(*address)?;
        let mut at = 0;
        for _ in 0..values.get(&elf::DT_VERDEFNUM).copied().unwrap_or(0) {
            let version: &elf::Verdef<Endianness> = record(part, at)?;
            let aux = at.saturating_add(version.vd_aux.get(endian) as usize);
            let name: &elf::Verdaux<Endianness> = record(part, aux)?;
            found
                .offers
                .insert(string(name.vda_name.get(endian).into())?);
            match version.vd_next.get(endian) {
                0 => break,
                next => at = at.saturating_add(next as usize),
            }
        }
    }
    read_functions::<Elf>(header, endian, data, &numbers, &mut found);
    found.system = other_system::<Elf>(header, endian, data, &found);
    Ok(found)
}

/// The instructions without which glibc refuses to load the file.
fn needed_instructions<Elf: FileHeader<Endian = Endianness>>(
    segment: &Elf::ProgramHeader,
    endian: Endianness,
    data: &[u8],
) -> Option<u32> {
    let notes = segment.data(endian, data).ok()?;
    let mut notes = NoteIterator::<Elf>::new(endian, segment.p_align(endian), notes).ok()?;
    let mut properties = notes.find_map(|note| note.ok()?.gnu_properties(endian))?;
    let is_needed = |kind| kind == elf::GNU_PROPERTY_X86_ISA_1_NEEDED;
    let needed =
        properties.find_map(|property| property.ok().filter(|p| is_needed(p.pr_type())))?;
    needed.data_u32(endian).ok()
}

fn record<T: object::Pod>(table: &[u8], at: usize) -> Result<&T, Error> {
    let bytes = table.get(at..).unwrap_or_default();
    let record = object::pod::from_bytes(bytes);
    record.map_or_else(
        |()| Err(Error::Malformed("a list of versions has no end".into())),
        |(record, _)| Ok(record),
    )
}

/// Notes which functions need which version. This only makes the messages
/// better, so damage does not matter here, and neither do missing sections.
fn read_functions<Elf: FileHeader<Endian = Endianness>>(
    header: &Elf,
    endian: Endianness,
    data: &[u8],
    numbers: &HashMap<u16, usize>,
    found: &mut Facts,
) {
    let Ok(sections) = header.sections(endian, data) else {
        return;
    };
    let Ok(symbols) = sections.symbols(endian, data, elf::SHT_DYNSYM) else {
        return;
    };
    let versions = sections.versions(endian, data).ok().flatten();
    let mut limit = Limit::of(data);
    for (index, symbol) in symbols.enumerate() {
        if symbol.st_shndx(endian) != elf::SHN_UNDEF {
            continue;
        }
        let Ok(name) = symbol.name(endian, symbols.strings()) else {
            continue;
        };
        if limit.count(name).is_err() {
            return;
        }
        let name = || String::from_utf8_lossy(name);
        if !found.starts_qt {
            found.starts_qt = qt::starts(&name());
        }
        let number = (versions.as_ref()).map(|table| table.version_index(endian, index).index().0);
        let Some(place) = number.and_then(|number| numbers.get(&number)) else {
            continue;
        };
        if let Some(wanted) = found.wanted.get_mut(*place) {
            wanted.count += 1;
            if wanted.functions.len() < NAMED {
                wanted.functions.push(name().into_owned());
            }
        }
    }
}

/// Which system a file is for, if it is not Linux.
fn other_system<Elf: FileHeader<Endian = Endianness>>(
    header: &Elf,
    endian: Endianness,
    data: &[u8],
    facts: &Facts,
) -> Option<&'static str> {
    let interpreter = facts.interpreter.as_deref().unwrap_or_default();
    let needs = |name| facts.needed.iter().any(|library| library == name);
    let has_android_note = || {
        let sections = header.sections(endian, data).ok()?;
        sections.section_by_name(endian, b".note.android.ident")
    };
    match header.e_ident().os_abi {
        elf::ELFOSABI_FREEBSD => Some("FreeBSD"),
        elf::ELFOSABI_NETBSD => Some("NetBSD"),
        elf::ELFOSABI_OPENBSD => Some("OpenBSD"),
        elf::ELFOSABI_SOLARIS => Some("Solaris"),
        _ if interpreter.starts_with("/system/bin/linker")
            || needs("liblog.so")
            || has_android_note().is_some() =>
        {
            Some("Android")
        }
        _ if interpreter.starts_with("/libexec/ld-elf") || needs("libc.so.7") => Some("FreeBSD"),
        _ => None,
    }
}

/// The libraries of a package under all their names.
pub(crate) struct Libraries<'a> {
    package: &'a Package,
    files: HashMap<&'a str, Vec<&'a Binary>>,
    paths: HashMap<PathBuf, &'a Binary>,
    /// Names of libraries that some file finds by itself. Once it has loaded one,
    /// the others can use it, too.
    found: BTreeSet<&'a str>,
    /// Those that some file names.
    needed: BTreeSet<&'a str>,
    /// The package has a plugin that Qt needs for windows.
    qt_platform: bool,
}

impl<'a> Libraries<'a> {
    pub fn of(package: &'a Package) -> Self {
        let mut all = Self {
            package,
            files: HashMap::new(),
            paths: HashMap::new(),
            found: BTreeSet::new(),
            needed: BTreeSet::new(),
            qt_platform: qt::has_platform(&package.binaries, Format::Elf),
        };
        // The loader of PyInstaller tells the system to look there.
        let folders = package.binaries.iter().filter_map(|b| b.folder.as_deref());
        let folders: BTreeSet<&Path> = folders.collect();
        let known = (package.binaries.iter()).filter_map(|binary| Some((binary, binary.linux()?)));
        for (binary, facts) in known {
            all.paths.insert(normalize(&binary.path), binary);
            let name = binary.path.file_name().and_then(|name| name.to_str());
            let names: BTreeSet<&str> = name.into_iter().chain(facts.soname.as_deref()).collect();
            // The system finds what a package installs there.
            let is_installed = package.depends.is_some()
                && (package.root.as_ref())
                    .and_then(|root| binary.dir().strip_prefix(root).ok())
                    .is_some_and(is_library_dir);
            // There, only the name of the file counts.
            let found = name.filter(|_| folders.contains(binary.dir()));
            all.found.extend(found);
            for name in names {
                all.files.entry(name).or_default().push(binary);
                if is_installed {
                    all.found.insert(name);
                }
            }
            for name in &facts.needed {
                all.needed.insert(name);
                if !all.found.contains(name.as_str())
                    && places(facts, binary.dir())
                        .take_while(|_| package.may_search(1))
                        .any(|dir| dir.is_some_and(|dir| package.exists(&dir.join(name))))
                {
                    all.found.insert(name);
                }
            }
        }
        all
    }

    pub fn files(&self, name: &str, user: &Binary) -> impl Iterator<Item = &'a Binary> {
        let path = from_origin(name, user.dir());
        let named = path.and_then(|path| self.paths.get(&normalize(&path)));
        let files = self.files.get(name).into_iter().flatten().chain(named);
        let files = files.copied().take_while(|_| self.package.may_search(1));
        files.filter(|file| file.identity.arches == user.identity.arches)
    }

    fn find(&self, name: &str, user: &Binary) -> impl Iterator<Item = &'a Facts> {
        self.files(name, user).filter_map(Binary::linux)
    }

    fn has(&self, name: &str, user: &Binary) -> bool {
        self.find(name, user).next().is_some()
    }
}

/// The directories where a file in `dir` looks for its libraries. Those that have nothing
/// to do with the package are `None`.
fn places(facts: &Facts, dir: &Path) -> impl Iterator<Item = Option<PathBuf>> {
    let rpaths = facts.rpaths.iter();
    rpaths.map(move |rpath| from_origin(rpath, dir))
}

/// The place of something that a file in `dir` names by its own place.
fn from_origin(path: &str, dir: &Path) -> Option<PathBuf> {
    let mut origins = ["$ORIGIN", "${ORIGIN}"].iter();
    let rest = origins.find_map(|origin| path.strip_prefix(origin))?;
    Some(dir.join(rest.trim_start_matches('/')))
}

pub(crate) fn judge(
    facts: &Facts,
    binary: &Binary,
    package: &Package,
    libraries: &Libraries<'_>,
    options: &Options,
    report: &mut Report,
) {
    if let Some(system) = facts.system {
        report.not_checked.push(Gap::OtherSystem(system));
        return;
    }
    let file = File {
        facts,
        binary,
        package,
        libraries,
        arch: binary.identity.arches.first().map_or("", String::as_str),
        musl: is_for_musl(facts),
    };
    file.check_loader(report);
    let (oldest, why) = file.oldest_glibc(options);
    let mut needs = Needs::default();
    file.check_versions(oldest, &why, &mut needs, report);
    file.check_libraries(&mut needs, report);
    report.needs.push(needs);
    file.check_processor(report);
    file.check_memory(oldest, report);
    file.check_qt(report);
    file.check_app_image(report);
}

/// A file with everything that decides whether it starts.
struct File<'a> {
    facts: &'a Facts,
    binary: &'a Binary,
    package: &'a Package,
    libraries: &'a Libraries<'a>,
    arch: &'a str,
    /// It uses another C library than most distributions.
    musl: bool,
}

impl File<'_> {
    /// Whether the system has what loads the file.
    fn check_loader(&self, report: &mut Report) {
        if self.musl && !names_musl(self.package, &self.binary.path) {
            report.findings.push(finding(
                "linux-needs-musl",
                Severity::Warning,
                "is built for musl, so it only runs on Alpine Linux and similar systems".into(),
                "for all others, build it with glibc, or link it statically",
                None,
            ));
        }
        let interpreter = self.facts.interpreter.as_ref();
        let Some(interpreter) = interpreter.filter(|_| self.facts.program) else {
            return;
        };
        let (severity, message, help) = if !interpreter.starts_with('/') {
            // This is the program that an AppImage starts first. It knows the place.
            let root = self.package.root.as_ref();
            if root.is_some_and(|root| self.package.exists(&root.join("AppRun"))) {
                return;
            }
            (
                Severity::Warning,
                format!("is started through {interpreter} in the current directory"),
                "start it from its own directory, or through a script that calls the loader",
            )
        } else if !is_system_path(interpreter) {
            (
                Severity::Error,
                format!(
                    "is started through {interpreter}, which other computers do not have; they say \"No such file or directory\""
                ),
                "build it outside of Nix, Guix or Conda",
            )
        } else {
            return;
        };
        let fix = usual_interpreter(self.arch).map(|usual| Fix {
            toolchain: None,
            how: "or run this for the file",
            line: format!("patchelf --set-interpreter {usual} FILE"),
        });
        let rule = "linux-foreign-interpreter";
        (report.findings).push(finding(rule, severity, message, help, fix));
    }

    /// Whether the libraries are new enough.
    fn check_versions(&self, oldest: Version, why: &str, needs: &mut Needs, report: &mut Report) {
        let mut glibc: Vec<(Version, &Wanted)> = Vec::new();
        let mut gcc: Vec<(u32, &Wanted)> = Vec::new();
        for wanted in &self.facts.wanted {
            let mut shipped = self.libraries.find(&wanted.library, self.binary);
            let fits =
                |file: &Facts| file.offers.is_empty() || file.offers.contains(&wanted.version);
            if self.libraries.has(&wanted.library, self.binary) {
                if !shipped.any(fits) {
                    report.findings.push(finding(
                        "linux-wrong-library",
                        Severity::Error,
                        format!(
                            "needs {} of {}, which the one in the package does not have",
                            wanted.version, wanted.library
                        ),
                        "ship the version of the library that the file was linked with",
                        None,
                    ));
                }
            } else if let Some(version) = distributions::gcc_of(&wanted.version) {
                gcc.push((version, wanted));
            } else if let Some(number) = wanted.version.strip_prefix("GLIBC_") {
                let asked = (self.package.depends.as_ref())
                    .is_some_and(|depends| depends.glibc_features.contains(&wanted.version));
                match glibc_version(number) {
                    Some(version) => glibc.push((version, wanted)),
                    None if asked => {}
                    None => report.findings.push(finding(
                        "linux-glibc-too-new",
                        Severity::Warning,
                        format!(
                            "needs {} of glibc, which only some versions have",
                            wanted.version
                        ),
                        "build it with an older glibc",
                        None,
                    )),
                }
            }
        }

        let newest = glibc.iter().max_by_key(|(version, _)| *version);
        needs.glibc = newest.map(|(version, _)| *version);
        if let Some((version, wanted)) = newest.filter(|(version, _)| *version > oldest) {
            let mut finding = finding(
                "linux-glibc-too-new",
                Severity::Error,
                format!("needs glibc {version}, but {why}"),
                "build it on a system with an old glibc; newer ones run it, too",
                older_glibc(oldest, self.arch, report.toolchain),
            );
            if wanted.count <= NAMED {
                finding.functions.clone_from(&wanted.functions);
            }
            report.findings.push(finding);
        }
        let asked = (self.package.depends.as_ref()).and_then(|depends| depends.gcc);
        let usual = distributions::usual_gcc(oldest).max(asked.unwrap_or(0));
        let newest = gcc.iter().max_by_key(|(version, _)| *version);
        needs.gcc = newest.map(|(version, _)| *version);
        let newest = newest.filter(|(version, _)| *version > usual && !self.musl);
        if let Some((version, wanted)) = newest {
            report.findings.push(finding(
                "linux-libstdcxx-too-new",
                Severity::Error,
                format!(
                    "needs {} from {} of GCC {version}, but systems with glibc {oldest} have that of GCC {usual}",
                    wanted.version, wanted.library
                ),
                "link the C++ library statically, ship it, or build with an older GCC",
                Some(Fix {
                    toolchain: None,
                    how: "pass this to the compiler when linking",
                    line: "-static-libstdc++ -static-libgcc".into(),
                }),
            ));
        }
    }

    /// The glibc that the file has to work with, and why.
    fn oldest_glibc(&self, options: &Options) -> (Version, String) {
        let depends = self.package.depends.as_ref();
        let promised = depends.map_or_else(
            || self.package.name.as_deref().and_then(promised),
            |depends| depends.glibc,
        );
        let asked =
            (options.min_glibc).or_else(|| promised.is_none().then_some(Options::OLDEST_GLIBC));
        // What installs the package believes it, whatever the options say.
        let oldest = [asked, promised].into_iter().flatten().min();
        let oldest = possible(oldest.unwrap_or(Options::OLDEST_GLIBC), self.arch);
        let why = match promised {
            Some(version) if version <= oldest && depends.is_some() => {
                format!("the package only asks for {version}")
            }
            Some(version) if version <= oldest => {
                format!("the name of the package promises {version}")
            }
            _ => format!("{oldest} has to work"),
        };
        (oldest, why)
    }

    /// Whether the libraries are there.
    /// The name of a library file, if the program needs it under another one that no file
    /// or link in the package has. Something else may have loaded what a library needs, and
    /// then the names of the files do not count. LWJGL does this.
    fn renamed(&self, name: &str) -> Option<&str> {
        // Debian and Fedora add the links when they install the package.
        if !self.facts.program || self.package.depends.is_some() {
            return None;
        }
        let mut files = self.libraries.files(name, self.binary).peekable();
        let first = files.peek()?.path.file_name()?.to_str();
        let is_there = files.any(|file| self.package.exists(&file.dir().join(name)));
        first.filter(|_| !is_there)
    }

    fn check_libraries(&self, needs: &mut Needs, report: &mut Report) {
        let mut common = BTreeSet::new();
        let mut depends = BTreeSet::new();
        let mut hidden = false;
        for name in &self.facts.needed {
            // The loader does not search for it then.
            let path = from_origin(name, self.binary.dir());
            let is_there = path.is_some_and(|path| self.package.exists(&path));
            let is_shipped = is_there
                || self.libraries.has(name, self.binary)
                || self.libraries.found.contains(name.as_str());
            if !is_shipped {
                needs.libraries.insert(name.clone());
            }
            if name.starts_with('/') && !is_system_path(name) {
                report.findings.push(finding(
                    "linux-foreign-library",
                    Severity::Error,
                    format!("needs {name}, a path that only the computer has that built it"),
                    "link the library by its name, with -L and -l, and give it a soname",
                    None,
                ));
            } else if is_there {
            } else if self.libraries.has(name, self.binary) {
                if self.libraries.found.contains(name.as_str()) {
                } else if let Some(file) = self.renamed(name) {
                    report.findings.push(finding(
                        "linux-missing-library",
                        Severity::Warning,
                        format!("needs {name}, but in the package its name is only {file}"),
                        "rename the file, or add a link with the first name next to it",
                        None,
                    ));
                } else {
                    hidden = true;
                }
            } else if is_shipped
                || (distributions::is_everywhere(name) && !self.musl)
                || is_musl(name)
                || (!self.facts.program && Host::brings_so(name))
                || (self.package.depends.as_ref())
                    .is_some_and(|depends| depends.libraries.contains(name))
            {
            } else if self
                .package
                .depends
                .as_ref()
                .is_some_and(|depends| depends.some)
            {
                depends.insert(name.clone());
            } else if let Some(name) = distributions::common(name).or_else(|| gcc_library(name)) {
                common.insert(name);
            } else {
                report.findings.push(finding(
                    "linux-missing-library",
                    Severity::Warning,
                    format!(
                        "needs {name}: neither in the package nor the same on every distribution"
                    ),
                    "ship it with the package, link it statically, or tell users to install it",
                    None,
                ));
            }
        }
        if hidden {
            report.not_checked.push(Gap::LibraryPath);
        }
        if !depends.is_empty() {
            report.not_checked.push(Gap::DependencyLibraries(depends));
        }
        if !common.is_empty() {
            report.not_checked.push(Gap::SystemLibraries(common));
        }
    }

    /// Whether every processor has the instructions that the file asks for.
    fn check_processor(&self, report: &mut Report) {
        // Nobody looks at this in programs without a loader, and musl does not either.
        let is_alone = self.facts.program && self.facts.interpreter.is_none();
        let needed = self.facts.instructions.filter(|_| !is_alone && !self.musl);
        let has = |level| needed.is_some_and(|needed| needed & level != 0);
        let level = if has(elf::GNU_PROPERTY_X86_ISA_1_V4) {
            4
        } else if has(elf::GNU_PROPERTY_X86_ISA_1_V3) {
            3
        } else if has(elf::GNU_PROPERTY_X86_ISA_1_V2) {
            2
        } else {
            1
        };
        let of_go = self.facts.go_processor.unwrap_or(1);
        report.findings.extend(if of_go >= level {
            toolchain::new_processor_for_go("linux-cpu-too-new", of_go)
        } else {
            toolchain::new_processor(
                "linux-cpu-too-new",
                level,
                "glibc refuses to load it on others",
                "build it for all processors, on a system that is made for them, too",
                Fix {
                    toolchain: None,
                    how: "for example on GitHub, whose newer Ubuntu asks for x86-64-v3",
                    line: "runs-on: ubuntu-24.04".into(),
                },
            )
        });
    }

    /// Whether the system can put the file into its memory.
    fn check_memory(&self, oldest: Version, report: &mut Report) {
        let facts = self.facts;
        // musl does not look at the first.
        if facts.executable_stack && !facts.program && !facts.needed.is_empty() && !self.musl {
            // Python and others load their modules later.
            let name = self.binary.path.file_name().and_then(|name| name.to_str());
            let mut names = name.into_iter().chain(facts.soname.as_deref());
            let severity = match names.any(|name| self.libraries.needed.contains(name)) {
                true => Severity::Warning,
                false => Severity::Error,
            };
            report.findings.push(finding(
                "linux-executable-stack",
                severity,
                "wants to run code on the stack, which glibc 2.41 and later refuse for libraries that a program loads while it runs".into(),
                "most often, a file in assembly language lacks a section .note.GNU-stack",
                Some(Fix {
                    toolchain: None,
                    how: "or run this for the file",
                    line: "patchelf --clear-execstack FILE".into(),
                }),
            ));
        }
        let mut largest_page = facts.largest_page;
        // Linux itself leaves out empty parts when it starts a program, and musl does
        // not mind them either.
        if !facts.program && !self.musl {
            largest_page = largest_page.min(facts.largest_empty_page);
        }
        // No system has smaller pages.
        if largest_page < 1 << 12 {
            report.findings.push(finding(
                "linux-page-size",
                Severity::Error,
                "is damaged: a part is not at a place from which Linux can load it into memory"
                    .into(),
                "take the file as it was built; most often, strip has damaged it after patchelf",
                None,
            ));
            return;
        }
        if let Some(page) = facts.allocator_page.filter(|page| *page < 1 << 16) {
            let (how, line) = match report.toolchain {
                Some(Toolchain::Rust) => (
                    "set this environment variable when building",
                    "JEMALLOC_SYS_WITH_LG_PAGE=16",
                ),
                _ => (
                    "pass this to the script configure of jemalloc",
                    "--with-lg-page=16",
                ),
            };
            report.findings.push(finding(
                "linux-page-size",
                Severity::Error,
                format!(
                    "contains jemalloc for memory pages of up to {} KiB, but some ARM systems have up to 64 KiB",
                    page >> 10
                ),
                "build it for the largest pages, which work everywhere",
                Some(Fix {
                    toolchain: report.toolchain.filter(|t| *t == Toolchain::Rust),
                    how,
                    line: line.into(),
                }),
            ));
        }
        // Older versions of glibc also refuse libraries that only say so.
        if !facts.program && !self.musl && oldest < Version::new(2, 35, 0) {
            largest_page = largest_page.min(facts.alignment);
        }
        if self.arch == "arm64" && largest_page < 1 << 16 {
            report.findings.push(finding(
                "linux-page-size",
                Severity::Error,
                format!(
                    "only works with memory pages of up to {} KiB, but some ARM systems have up to 64 KiB",
                    largest_page >> 10
                ),
                "align it for the largest pages, which work everywhere",
                Some(Fix {
                    toolchain: None,
                    how: "pass this to the compiler when linking",
                    line: "-Wl,-z,max-page-size=65536".into(),
                }),
            ));
        }
    }

    /// Whether the files in an AppImage can be reached.
    fn check_app_image(&self, report: &mut Report) {
        if self.facts.loads_fuse2 {
            report.findings.push(finding(
                "linux-needs-fuse2",
                Severity::Warning,
                "is an AppImage that needs libfuse.so.2, which new distributions do not install"
                    .into(),
                "make it with a newer runtime, which needs no library",
                None,
            ));
        }
        // Otherwise, the files belong to the same package.
        let files = self.package.files.as_ref().map_or(0, BTreeSet::len);
        let is_open = self.package.root.as_ref() == Some(&self.binary.path) && files > 1;
        if self.facts.app_image && !is_open {
            report.not_checked.push(Gap::AppImageFiles);
        }
    }

    fn check_qt(&self, report: &mut Report) {
        let has_qt =
            |name: &String| qt::is_own(Path::new(name)) && self.libraries.has(name, self.binary);
        if self.facts.starts_qt
            && !self.libraries.qt_platform
            && !qt::is_own(&self.binary.path)
            && self.facts.needed.iter().any(has_qt)
        {
            report.findings.push(finding(
                "linux-missing-qt-plugin",
                Severity::Error,
                "uses Qt, but the package has no libqxcb.so or libqwayland.so, which Qt loads by itself".into(),
                "copy the plugins of Qt into the directory plugins/platforms",
                None,
            ));
        }
    }
}

fn finding(
    rule: &'static str,
    severity: Severity,
    message: String,
    help: &'static str,
    fix: Option<Fix>,
) -> Finding {
    Finding {
        rule,
        severity,
        arch: None,
        message,
        functions: Vec::new(),
        help: Some(help),
        fix,
    }
}

/// Whether the loader looks into a directory without being told so, such as
/// `usr/lib/x86_64-linux-gnu`.
fn is_library_dir(dir: &Path) -> bool {
    let dir = dir.to_string_lossy().replace('\\', "/");
    let dir = dir.strip_prefix("usr/").unwrap_or(&dir);
    let dir = dir.strip_prefix("local/").unwrap_or(dir);
    ["lib", "lib32", "lib64"].contains(&dir)
        || (dir.strip_prefix("lib/"))
            .is_some_and(|rest| rest.contains("-linux-") && !rest.contains('/'))
}

/// Where distributions put their libraries, such as `/lib64`.
fn is_system_path(path: &str) -> bool {
    path.starts_with("/lib") || path.starts_with("/usr/lib")
}

/// `2.34`, or one of the few versions with a name.
pub(crate) fn glibc_version(name: &str) -> Option<Version> {
    match name {
        "ABI_DT_RELR" => Some(Version::new(2, 36, 0)),
        _ => name.parse().ok(),
    }
}

/// glibc has not always known every processor.
pub(crate) fn possible(version: Version, arch: &str) -> Version {
    let first = match arch {
        "arm64" | "ppc64le" => Version::new(2, 17, 0),
        "loongarch64" => Version::new(2, 36, 0),
        "riscv64" => Version::new(2, 27, 0),
        _ => return version,
    };
    version.max(first)
}

/// The oldest glibc that the name of a wheel for Python promises, such as
/// `manylinux_2_17_x86_64`.
fn promised(package: &str) -> Option<Version> {
    let tags = package.strip_suffix(".whl")?.rsplit('-').next()?;
    let of_tag = |tag: &str| {
        let rest = tag.strip_prefix("manylinux")?;
        let old = [
            ("1_", Version::new(2, 5, 0)),
            ("2010_", Version::new(2, 12, 0)),
            ("2014_", Version::new(2, 17, 0)),
        ];
        if let Some((_, version)) = old.iter().find(|(name, _)| rest.starts_with(name)) {
            return Some(*version);
        }
        let mut numbers = rest.strip_prefix('_')?.split('_');
        let major = numbers.next()?.parse().ok()?;
        Some(Version::new(major, numbers.next()?.parse().ok()?, 0))
    };
    tags.split('.').filter_map(of_tag).min()
}

fn is_musl(library: &str) -> bool {
    library == "libc.so" || library.starts_with("libc.musl-") || library.starts_with("ld-musl-")
}

fn is_for_musl(facts: &Facts) -> bool {
    let interpreter = facts.interpreter.as_deref().unwrap_or_default();
    interpreter.contains("/ld-musl-") || facts.needed.iter().any(|name| is_musl(name))
}

/// Alpine Linux only installs them on demand.
fn gcc_library(name: &str) -> Option<&'static str> {
    let mut libraries = ["libgcc_s.so.1", "libstdc++.so.6"].into_iter();
    libraries.find(|library| *library == name)
}

/// Whoever writes it into the name does not surprise anybody.
fn names_musl(package: &Package, path: &Path) -> bool {
    let inside = match &package.root {
        Some(root) if package.name.is_none() => path.strip_prefix(root).unwrap_or(path),
        _ => path,
    };
    let name = inside.to_string_lossy().to_ascii_lowercase();
    name.contains("musl") || name.contains("alpine")
}

fn usual_interpreter(arch: &str) -> Option<&'static str> {
    Some(match arch {
        "arm64" => "/lib/ld-linux-aarch64.so.1",
        "i386" => "/lib/ld-linux.so.2",
        "x86_64" => "/lib64/ld-linux-x86-64.so.2",
        _ => return None,
    })
}

/// How to build for an old glibc.
fn older_glibc(oldest: Version, arch: &str, toolchain: Option<Toolchain>) -> Option<Fix> {
    let arch = if arch == "arm64" { "aarch64" } else { arch };
    if !["aarch64", "x86_64"].contains(&arch) {
        return None;
    }
    let (how, line) = match toolchain {
        Some(Toolchain::Go) => (
            "build without C, if the program does not need it",
            "CGO_ENABLED=0".to_owned(),
        ),
        Some(Toolchain::Rust) => (
            "with https://github.com/rust-cross/cargo-zigbuild",
            format!("cargo zigbuild --release --target {arch}-unknown-linux-gnu.{oldest}"),
        ),
        _ => {
            let image = match (oldest.major, oldest.minor) {
                (2, ..28) => "manylinux2014",
                (2, ..34) => "manylinux_2_28",
                _ => "manylinux_2_34",
            };
            (
                "for example in this container, with your own command at the end",
                format!(
                    "docker run --rm -v \"$PWD:/src\" -w /src quay.io/pypa/{image}_{arch} make"
                ),
            )
        }
    };
    Some(Fix {
        toolchain: toolchain.filter(|t| [Toolchain::Go, Toolchain::Rust].contains(t)),
        how,
        line,
    })
}
