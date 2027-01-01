// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap, HashSet},
    ffi::OsStr,
    path::Path,
};

use memchr::memmem;
use object::{
    BigEndian, Endianness, FileKind, macho,
    read::macho::{CodeSignature, ExportsTrieIterator, LoadCommandVariant, MachHeader, Nlist},
};
use sha2::{Digest, Sha256};

use crate::{
    Binary, Error, Finding, Fix, Format, Needs, Options, Report, Severity, Toolchain, Version,
    arch_name, libcxx,
    names::{self, Limit, Names, check_number},
    package::Package,
    qt, shell_word, shorten, swift,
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
    dylibs: Vec<Dylib>,
    /// Under which others refer to this library.
    install_name: Option<String>,
    /// The names of what others can use, if they are readable.
    exports: Option<Names>,
    pub unread_names: bool,
    rpaths: Vec<String>,
    /// What it needs from the C++ library of macOS that not every version has.
    recent: Vec<(Version, String)>,
    signature: Signature,
    /// The team whose certificate is behind the signature.
    team: Option<String>,
    /// macOS only lets the program load libraries of the same team.
    own_team_only: bool,
    /// A program rather than a library.
    pub program: bool,
}

pub(crate) const MISLEADING_NAME: &str = "mac-misleading-name";
pub(crate) const NOT_EXECUTABLE: &str = "mac-not-executable";

impl Facts {
    /// About how much memory it needs.
    pub fn size(&self) -> usize {
        let dylibs = self.dylibs.iter().map(|dylib| {
            size_of::<Dylib>() + names::size(&dylib.symbols) + names::size([&dylib.path])
        });
        size_of::<Self>()
            + dylibs.sum::<usize>()
            + self.exports.as_ref().map_or(0, Names::size)
            + names::size(&self.rpaths)
            + names::size(&self.team)
            + names::size(self.recent.iter().map(|(_, name)| name))
    }

    /// The libraries without which the binary does not start.
    pub fn linked(&self) -> impl Iterator<Item = &str> {
        let dylibs = self.dylibs.iter().filter(|dylib| !dylib.optional);
        dylibs.map(|dylib| &*dylib.path)
    }
}

/// A library that a binary names.
struct Dylib {
    path: String,
    /// The binary tolerates its absence.
    optional: bool,
    /// Whoever uses the binary also gets what is in the library.
    passed_on: bool,
    /// What the binary needs from it.
    symbols: Vec<String>,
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

/// The libraries of a package by the name of the file, and by the one that they
/// give themselves, as some projects rename them.
pub(crate) struct Dylibs<'a> {
    package: &'a Package,
    files: HashMap<&'a OsStr, Vec<&'a Binary>>,
    /// The package has a plugin that Qt needs for windows.
    qt_platform: bool,
}

impl<'a> Dylibs<'a> {
    pub fn of(package: &'a Package) -> Self {
        let mut files: HashMap<_, Vec<_>> = HashMap::new();
        for binary in &package.binaries {
            let own = binary.macos_slices().iter();
            let own =
                own.filter_map(|(_, facts)| Path::new(facts.install_name.as_ref()?).file_name());
            let names: BTreeSet<&OsStr> = binary.path.file_name().into_iter().chain(own).collect();
            for name in names {
                files.entry(name).or_default().push(binary);
            }
        }
        Self {
            package,
            files,
            qt_platform: qt::has_platform(&package.binaries, Format::MachO),
        }
    }

    pub fn find(&self, path: &str, arch: &str) -> impl Iterator<Item = &'a Binary> {
        let files = Path::new(path)
            .file_name()
            .and_then(|name| self.files.get(name));
        (files.into_iter().flatten().copied())
            .take_while(|_| self.package.may_search(1))
            .filter(move |file| file.macos(arch).is_some_and(|facts| !facts.program))
    }

    /// The files that macOS loads for a path. It goes by the name of the file. Only if
    /// there is none, somebody has renamed the library.
    pub fn linked(&self, path: &str, arch: &str) -> impl Iterator<Item = &'a Binary> {
        let name = Path::new(path).file_name();
        let is_named = move |file: &&Binary| file.path.file_name() == name;
        let any = self.find(path, arch).any(|file| is_named(&file));
        self.find(path, arch)
            .filter(move |file| !any || is_named(file))
    }

    /// Whether the library says that its name is another one, and a file beside it has
    /// that name. This happens if links to a library become copies.
    pub fn is_spare(&self, library: &Binary) -> bool {
        let mut slices = library.macos_slices().iter().peekable();
        slices.peek().is_some()
            && slices.all(|(arch, facts)| {
                let Some(path) = &facts.install_name else {
                    return false;
                };
                let name = Path::new(path).file_name();
                name != library.path.file_name()
                    && self
                        .find(path, arch)
                        .any(|file| file.path.file_name() == name && file.dir() == library.dir())
            })
    }

    fn has_install_name(&self, name: &str, arch: &str) -> bool {
        let mut files = self.find(name, arch).filter_map(|file| file.macos(arch));
        files.any(|facts| facts.install_name.as_deref() == Some(name))
    }

    /// Whether some library with this name has the symbol, or at least nothing
    /// speaks against it.
    fn may_have(&self, path: &str, symbol: &str, arch: &str, depth: usize) -> bool {
        let mut libraries = (self.find(path, arch))
            .filter_map(|file| file.macos(arch))
            .peekable();
        depth > 8
            || libraries.peek().is_none()
            || libraries.any(|facts| {
                let own = facts.exports.as_ref();
                own.is_none_or(|names| names.contains(symbol))
                    || (facts.dylibs.iter().filter(|dylib| dylib.passed_on))
                        .any(|dylib| self.may_have(&dylib.path, symbol, arch, depth + 1))
            })
    }
}

/// What the rest of the package tells about a binary.
pub(crate) struct Surroundings<'a> {
    pub dir: &'a Path,
    /// Programs that may load this library.
    pub programs: Option<&'a Programs<'a>>,
    /// Something from outside of the package loads this library, and may have loaded
    /// others before.
    pub foreign_loader: bool,
    pub package: &'a Package,
    pub libraries: &'a Dylibs<'a>,
    /// The version that the package promises, and where it does so.
    pub promised: Option<(Version, Promise)>,
    /// The version from which on comparable binaries work.
    pub usual: Option<Version>,
    /// The program was made with PyInstaller. It loads Python without any link to it.
    pub loads_python: bool,
}

impl Surroundings<'_> {
    /// Whether the binary is where the main program of an app is, and nobody has signed
    /// the app as a whole.
    fn is_unsealed_app(&self, arch: &str) -> bool {
        let Some(app) = self.dir.ancestors().nth(2).filter(|app| {
            self.dir.ends_with("Contents/MacOS") && app.extension().is_some_and(|e| e == "app")
        }) else {
            return false;
        };
        let has = |file| self.package.exists(&app.join("Contents").join(file));
        // Without its description, it is only a part of an app.
        if !has("Info.plist") || has("_CodeSignature/CodeResources") {
            return false;
        }
        // One without a signature may be the main program.
        let mut others = self.package.binaries.iter();
        !others.any(|other| {
            !self.package.may_search(1)
                || other.dir() == self.dir
                    && (other.macos(arch))
                        .is_some_and(|facts| facts.program && facts.signature == Signature::Missing)
        })
    }
}

/// What the programs of a package have in common for its libraries.
#[derive(Default)]
pub(crate) struct Programs<'a> {
    dirs: BTreeSet<&'a Path>,
    /// Their rpaths, with the directories of the programs that have them.
    rpaths: BTreeSet<(&'a str, &'a Path)>,
    /// The version from which on all of them work.
    pub minimum: Option<Version>,
    /// What [`Self::search`] has found.
    searches: RefCell<HashMap<String, Option<bool>>>,
}

impl<'a> Programs<'a> {
    pub fn add(&mut self, dir: &'a Path, facts: &'a Facts) {
        self.dirs.insert(dir);
        let rpaths = facts.rpaths.iter().map(|rpath| (rpath.as_str(), dir));
        self.rpaths.extend(rpaths);
        self.minimum = self.minimum.max(facts.minimum);
    }

    /// Looks for a library as [`search`] does, for each program, but only once for
    /// each path.
    fn search(&self, path: &str, package: &Package) -> Option<bool> {
        if let Some(known) = self.searches.borrow().get(path) {
            return *known;
        }
        let result = match path.strip_prefix("@rpath/") {
            Some(file) => all_certain(self.rpaths.iter().map(|(rpath, dir)| {
                let path = format!("{}/{file}", rpath.trim_end_matches('/'));
                look(&path, dir, dir, package)
            })),
            None => all_certain(self.dirs.iter().map(|dir| look(path, dir, dir, package))),
        };
        self.searches.borrow_mut().insert(path.to_owned(), result);
        result
    }
}

/// Looks for a library that a binary in `dir` names, or one of its rpaths. Returns
/// `None` if it is there, and otherwise whether Crossbin would have seen it.
fn look(path: &str, dir: &Path, program: &Path, package: &Package) -> Option<bool> {
    if !package.may_search(1) {
        return None;
    }
    // Only an rpath leads to such a path. Programs with parts in Swift have this
    // one, where macOS has nothing else.
    let swift = path.strip_prefix("/usr/lib/swift/");
    if is_system_path(path) && swift.is_none_or(|file| file.starts_with("libswift")) {
        return None;
    }
    let place = if let Some(rest) = path.strip_prefix("@loader_path") {
        dir.join(rest.trim_start_matches('/'))
    } else if let Some(rest) = path.strip_prefix("@executable_path") {
        program.join(rest.trim_start_matches('/'))
    } else {
        return Some(true);
    };
    (!package.exists(&place)).then(|| !package.is_outside(&place))
}

/// Without a program in the package, the directory of the binary is the best guess
/// for that of the program.
fn search(path: &str, around: &Surroundings<'_>) -> Option<bool> {
    let own = look(path, around.dir, around.dir, around.package);
    let programs = (around.programs).filter(|_| path.starts_with("@executable_path"));
    let others = programs.map(|programs| programs.search(path, around.package));
    all_certain([own].into_iter().chain(others))
}

/// `None` if one of the searches has found something.
fn all_certain(mut searches: impl Iterator<Item = Option<bool>>) -> Option<bool> {
    searches.try_fold(true, |all, certain| Some(all && certain?))
}

#[derive(Clone, Copy)]
pub(crate) enum Promise {
    /// The name of the package.
    Name,
    /// `Info.plist` in the app.
    App {
        /// The binary is the program that macOS starts for the app.
        is_main: bool,
    },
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
    let own_qt = qt::is_own(&report.path);
    let newest = (facts.recent.iter()).map(|(since, _)| *since).max();
    let mut needs = Needs {
        arch: label.clone(),
        macos: (facts.minimum.max(newest)).map(|version| possible(version, arch)),
        ..Needs::default()
    };
    let twice = (facts.rpaths.iter().enumerate())
        .find(|(index, rpath)| facts.rpaths[..*index].contains(rpath));
    let mut add = |rule, severity, message, help, fix| {
        report.findings.push(Finding {
            rule,
            severity,
            arch: label.clone(),
            message,
            functions: Vec::new(),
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
                    Some((_, Promise::App { .. })) => {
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

    // If something else already asks for a newer version, that is the one that counts.
    let promised = around.promised.map(|(version, _)| version);
    let oldest = [facts.minimum, promised, options.min_macos].into_iter();
    let oldest = oldest.flatten().max();
    let oldest = oldest.map(|oldest| possible(oldest, arch));
    if let Some(oldest) = oldest
        && let Some((since, symbols)) = too_new(&facts.recent, oldest)
    {
        let mut what = shorten(&symbols);
        if let Some(feature) = libcxx::feature(symbols[0]) {
            what = format!("{feature} ({what})");
        }
        add(
            "mac-api-too-new",
            Severity::Error,
            format!(
                "uses {what}, which the C++ library of macOS has only since {since}, but it is meant to run from {oldest} on"
            ),
            Some("do without this part of C++, or require the newer macOS"),
            Some(Fix {
                toolchain: None,
                how: "for the newer macOS, set this environment variable when building",
                line: format!("MACOSX_DEPLOYMENT_TARGET=\"{since}\""),
            }),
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
        // Without any signature, users may still open the app in spite of a warning.
        Signature::Present if facts.program && around.is_unsealed_app(arch) => add(
            "mac-unsealed-app",
            Severity::Warning,
            "is signed, but the app around it is not; after a download, macOS says that the app \"is damaged and can't be opened\"".into(),
            Some("sign the whole app; even without a certificate, users can then allow it in the settings of macOS"),
            Some(Fix {
                toolchain: None,
                how: "run this as the last step, or `codesign -f --deep -s - MyApp.app` on macOS",
                line: "rcodesign sign MyApp.app".into(),
            }),
        ),
        Signature::Missing | Signature::Present => {}
    }

    let refused = refused(facts, arch, around);
    if !refused.is_empty() {
        add(
            "mac-library-validation",
            Severity::Error,
            format!(
                "has the hardened runtime, so macOS only lets it load libraries that the same team has signed, but not {}",
                shorten(&refused)
            ),
            Some(
                "sign everything with the same certificate, or, without one, leave out the hardened runtime",
            ),
            Some(Fix {
                toolchain: None,
                how: "or add this to the entitlements when you sign the program",
                line: "<key>com.apple.security.cs.disable-library-validation</key><true/>".into(),
            }),
        );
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
                line: format!("install_name_tool -delete_rpath {} FILE", shell_word(rpath)),
            }),
        );
    }

    let starts_qt = |dylib: &&Dylib| {
        dylib.symbols.iter().any(|name| qt::starts(name))
            && around.libraries.find(&dylib.path, arch).next().is_some()
    };
    if !around.libraries.qt_platform && !own_qt && facts.dylibs.iter().any(|d| starts_qt(&d)) {
        add(
            "mac-missing-qt-plugin",
            Severity::Error,
            "uses Qt, but the package has no libqcocoa.dylib, which Qt loads by itself".into(),
            Some("copy the plugins of Qt into the app"),
            Some(Fix {
                toolchain: None,
                how: "this program of Qt copies them, along with all libraries",
                line: "macdeployqt MyApp.app".into(),
            }),
        );
    }

    let mut from_swift = Vec::new();
    for dylib in &facts.dylibs {
        let path = &dylib.path;
        let mut severity = if dylib.optional {
            Severity::Warning
        } else {
            Severity::Error
        };
        let Some(Missing {
            rule,
            mut problem,
            mut help,
            certain,
        }) = judge_dylib(path, facts, around)
        else {
            if is_from_system(path, facts, around) {
                needs.libraries.insert(path.clone());
                let since = swift::since(path).filter(|_| !dylib.optional);
                from_swift.extend(since.map(|since| (since, path.clone())));
            }
            let missing: Vec<&str> = (dylib.symbols.iter())
                .filter(|symbol| !around.libraries.may_have(path, symbol, arch, 0))
                .map(String::as_str)
                .collect();
            if !missing.is_empty() {
                add(
                    "mac-missing-symbol",
                    severity,
                    format!(
                        "needs {} from {path}, which the one in the package does not have",
                        shorten(&missing)
                    ),
                    Some("ship the version of the library that the binary was linked with"),
                    None,
                );
            }
            continue;
        };
        if around.libraries.find(path, arch).next().is_none() {
            needs.libraries.insert(path.clone());
        }
        // Once it is loaded, macOS finds a library by this name alone. Python, for
        // example, often loads them one after the other.
        let known = !facts.program && around.libraries.has_install_name(path, arch);
        if known {
            problem += ", so something else has to load it first";
        }
        if known || !certain {
            severity = Severity::Warning;
        }
        let fix = elsewhere(path, arch, around).map(|place| {
            help = "the package has this library, but in another place";
            Fix {
                toolchain: None,
                how: "run this for the file, or llvm-install-name-tool on Linux, before you sign it",
                line: format!(
                    "install_name_tool -change {} {} FILE",
                    shell_word(path),
                    shell_word(&place)
                ),
            }
        });
        add(
            rule,
            severity,
            format!("needs {path}: {problem}"),
            Some(help),
            fix,
        );
    }

    let newest = from_swift.iter().map(|(since, _)| possible(*since, arch));
    needs.macos = needs.macos.max(newest.max());
    if let Some(oldest) = oldest
        && let Some((since, paths)) = too_new(&from_swift, oldest)
    {
        // The program around a library or plugin may bring those with an rpath along.
        let is_certain = !around.foreign_loader || paths.iter().any(|path| is_system_path(path));
        let names = paths.iter().filter_map(|path| path.rsplit('/').next());
        add(
            "mac-api-too-new",
            if is_certain {
                Severity::Error
            } else {
                Severity::Warning
            },
            format!(
                "needs {}, which macOS has only since {since}, but it is meant to run from {oldest} on",
                shorten(&names.collect::<Vec<_>>())
            ),
            Some("ship this library of Swift with the program, or require the newer macOS"),
            None,
        );
    }
    report.needs.push(needs);
}

/// The names of the libraries that a program needs at the start, but is not allowed to
/// load, because somebody else has signed them.
fn refused<'a>(facts: &'a Facts, arch: &str, around: &Surroundings<'a>) -> Vec<&'a str> {
    if !facts.program || !facts.own_team_only {
        return Vec::new();
    }
    let mut found = Vec::new();
    let mut known = HashSet::new();
    let python = around.package.binaries.iter().filter(|file| {
        let name = file.path.file_name().unwrap_or_default();
        let name = name.to_string_lossy();
        around.loads_python && (name == "Python" || name.starts_with("libpython3"))
    });
    let mut open: Vec<&Binary> = python.collect();
    let mut users = vec![facts];
    loop {
        while let Some(user) = users.pop() {
            // Others are not in the package, whatever their names are.
            for path in user.linked().filter(|path| path.starts_with('@')) {
                let mut files = around.libraries.find(path, arch);
                // With several of the same name, it is not clear which one counts.
                if let (Some(file), None) = (files.next(), files.next()) {
                    open.push(file);
                }
            }
        }
        let Some(file) = open.pop() else {
            found.sort_unstable();
            return found;
        };
        let Some(library) = file.macos(arch).filter(|_| known.insert(&file.path)) else {
            continue;
        };
        // Without certificates, there are no teams, and macOS does not take this for the
        // same one.
        let is_same = facts.team.is_some() && facts.team == library.team;
        if library.signature == Signature::Present && !is_same {
            let name = file.path.file_name().and_then(OsStr::to_str);
            found.extend(name);
        }
        users.push(library);
    }
}

/// What a binary needs from the C++ library that the oldest macOS does not have,
/// and the version that has all of it.
fn too_new(recent: &[(Version, String)], oldest: Version) -> Option<(Version, Vec<&str>)> {
    let mut found: Vec<&(Version, String)> = (recent.iter())
        .filter(|(since, _)| *since > oldest)
        .collect();
    // The newest first, because it decides.
    found.sort_by(|a, b| b.cmp(a));
    let since = found.first()?.0;
    Some((
        since,
        found.into_iter().map(|(_, name)| name.as_str()).collect(),
    ))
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
///
/// macOS refuses to open an app whose main program asks for a newer version. It starts
/// and loads all others, which then only fail if something is missing. But whoever
/// gives a version in the options wants all files to keep to it.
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
            match by {
                Promise::App { is_main: true } => Severity::Error,
                _ => Severity::Warning,
            },
            promised,
            match by {
                Promise::Name => format!("but the name of the package promises {promised}"),
                Promise::App { .. } => format!("but Info.plist of the app promises {promised}"),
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

/// Why a library is not there.
struct Missing {
    rule: &'static str,
    problem: String,
    help: &'static str,
    /// The binary does not look at places that Crossbin has not seen.
    certain: bool,
}

fn judge_dylib(path: &str, facts: &Facts, around: &Surroundings<'_>) -> Option<Missing> {
    if is_system_path(path) {
        return None;
    }
    if let Some(file) = path.strip_prefix("@rpath/") {
        let mut tried: BTreeSet<&str> = facts.rpaths.iter().map(String::as_str).collect();
        let mut certain = all_certain(tried.iter().map(|rpath| {
            let path = format!("{}/{file}", rpath.trim_end_matches('/'));
            search(&path, around)
        }))?;
        // The rpaths of the program apply to the libraries that it loads, too.
        if let Some(programs) = around.programs {
            certain &= programs.search(path, around.package)?;
            tried.extend(programs.rpaths.iter().map(|(rpath, _)| *rpath));
        }
        // macOS takes a library that is already there if it goes by the same name.
        certain &= !around.foreign_loader;
        let tried: Vec<&str> = tried.into_iter().collect();
        return Some(Missing {
            rule: "mac-missing-dylib",
            problem: if tried.is_empty() {
                "the binary has no rpath to look it up in".to_owned()
            } else {
                format!("not found in any rpath ({})", shorten(&tried))
            },
            help: "ship the library and add an rpath such as @executable_path/../lib",
            certain,
        });
    }
    if ["@loader_path", "@executable_path"]
        .iter()
        .any(|start| path.starts_with(start))
    {
        return Some(Missing {
            rule: "mac-missing-dylib",
            problem: "not where the binary expects it".to_owned(),
            help: "ship the library along with the binary",
            certain: search(path, around)?,
        });
    }
    Some(Missing {
        rule: "mac-foreign-dylib",
        problem: "this path exists only where the library was installed separately, for example by Homebrew"
            .to_owned(),
        help: "link it statically, or ship it and rewrite the path with install_name_tool",
        certain: true,
    })
}

/// Whether a library that a binary finds comes from macOS. Those of Swift, for
/// example, are looked up through the rpath `/usr/lib/swift`. Asks for the place
/// and not for the name, because the package can have a link with that name.
fn is_from_system(path: &str, facts: &Facts, around: &Surroundings<'_>) -> bool {
    let Some(file) = path.strip_prefix("@rpath/") else {
        return is_system_path(path);
    };
    let place = |rpath: &str| {
        let path = format!("{}/{file}", rpath.trim_end_matches('/'));
        (!is_system_path(&path)).then_some(path)
    };
    let mut own = facts.rpaths.iter().filter_map(|rpath| place(rpath));
    let mut others = (around.programs.iter())
        .flat_map(|programs| &programs.rpaths)
        .filter_map(|(rpath, dir)| Some((place(rpath)?, dir)));
    !own.any(|path| search(&path, around).is_none())
        && !others.any(|(path, dir)| look(&path, dir, dir, around.package).is_none())
}

/// Where the package has a library that is not where the binary looks for it.
fn elsewhere(path: &str, arch: &str, around: &Surroundings<'_>) -> Option<String> {
    let library = around.libraries.find(path, arch).next()?;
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
    let mut symbols = Vec::new();
    let (mut for_macos, mut for_others) = (false, false);
    // Together for all commands, as a hostile file can have each of them endlessly.
    let limit = &mut Limit::of(data);
    let mut commands = header.load_commands(endian, data, 0)?;
    while let Some(command) = commands.next()? {
        match command.cmd() {
            macho::LC_CODE_SIGNATURE if found.signature == Signature::Missing => {
                let place: &macho::LinkeditDataCommand<Endianness> = command.data()?;
                found.signature = match place.code_signature(endian, data) {
                    Ok(signature) if is_outdated(&signature, data) => Signature::Outdated,
                    Ok(signature) => {
                        read_signer(&signature, &mut found);
                        Signature::Present
                    }
                    Err(_) => Signature::Present,
                };
            }
            macho::LC_VERSION_MIN_MACOSX => {
                let minimum: &macho::VersionMinCommand<Endianness> = command.data()?;
                found.minimum = Some(version(minimum.version.get(endian)));
                found.sdk = Some(version(minimum.sdk.get(endian)));
                for_macos = true;
            }
            macho::LC_VERSION_MIN_IPHONEOS
            | macho::LC_VERSION_MIN_TVOS
            | macho::LC_VERSION_MIN_WATCHOS => for_others = true,
            _ => {}
        }
        match command.variant()? {
            LoadCommandVariant::BuildVersion(build, _) => match build.platform.get(endian) {
                macho::PLATFORM_MACOS => {
                    found.minimum = Some(version(build.minos.get(endian)));
                    found.sdk = Some(version(build.sdk.get(endian)));
                    for_macos = true;
                }
                // Programs for iPads that also run on macOS.
                macho::PLATFORM_MACCATALYST => for_macos = true,
                _ => for_others = true,
            },
            LoadCommandVariant::IdDylib(dylib) => {
                found.install_name = Some(text(command.string(endian, dylib.dylib.name)?));
            }
            LoadCommandVariant::Dylib(dylib) => {
                found.dylibs.push(Dylib {
                    path: text(command.string(endian, dylib.dylib.name)?),
                    optional: command.cmd() == macho::LC_LOAD_WEAK_DYLIB,
                    passed_on: command.cmd() == macho::LC_REEXPORT_DYLIB,
                    symbols: Vec::new(),
                });
            }
            LoadCommandVariant::Symtab(table) => {
                let needed = needed_symbols::<Mach>(table, endian, data, limit);
                found.unread_names |= needed.is_err();
                symbols = needed.unwrap_or_default();
            }
            LoadCommandVariant::DyldInfo(info) => {
                let trie = info.exports_trie(endian, data).ok();
                found.exports = trie.and_then(|trie| exports(trie, limit));
                found.unread_names |= found.exports.is_none();
            }
            LoadCommandVariant::LinkeditData(part)
                if command.cmd() == macho::LC_DYLD_EXPORTS_TRIE =>
            {
                let trie = part.exports_trie(endian, data).ok();
                found.exports = trie.and_then(|trie| exports(trie, limit));
                found.unread_names |= found.exports.is_none();
            }
            LoadCommandVariant::Rpath(rpath) => {
                found.rpaths.push(text(command.string(endian, rpath.path)?));
            }
            _ => {}
        }
    }
    // For iOS, for example.
    if for_others && !for_macos {
        return Err(Error::Unsupported);
    }
    check_number(&found.dylibs, "libraries")?;
    check_number(&found.rpaths, "rpaths")?;
    // The number of the library has no space for more.
    if found.dylibs.len() > macho::MAX_LIBRARY_ORDINAL.into() {
        found.unread_names = true;
    } else {
        for (library, symbol) in symbols {
            let Some(dylib) = found.dylibs.get_mut(library) else {
                continue;
            };
            if !is_system_path(&dylib.path) {
                dylib.symbols.push(symbol);
            } else if dylib.path == libcxx::PATH
                && let Some(since) = libcxx::since(&symbol)
            {
                found.recent.push((since, symbol));
            }
        }
    }
    Ok(found)
}

/// What a binary has to get from its libraries, with the index of the library.
fn needed_symbols<Mach: MachHeader<Endian = Endianness>>(
    table: &macho::SymtabCommand<Endianness>,
    endian: Endianness,
    data: &[u8],
    limit: &mut Limit,
) -> Result<Vec<(usize, String)>, Error> {
    let table = table.symbols::<Mach, _>(endian, data)?;
    let mut needed = Vec::new();
    for symbol in table.iter() {
        let library = symbol.library_ordinal(endian);
        if symbol.is_undefined()
            && !library.is_reserved()
            && symbol.n_desc(endian).0 & macho::N_WEAK_REF.0 == 0
        {
            let name = symbol.name(endian, table.strings())?;
            limit.count(name)?;
            let name = String::from_utf8_lossy(name).into_owned();
            needed.push((usize::from(library.0) - 1, name));
        }
    }
    Ok(needed)
}

fn exports(trie: ExportsTrieIterator<'_>, limit: &mut Limit) -> Option<Names> {
    let names = trie.map(|export| export.map(|export| export.into_name()));
    Names::collect(names, limit).ok()
}

fn read_signer(signature: &CodeSignature<'_>, found: &mut Facts) {
    /// Those of Apple have ten characters.
    const LONGEST_TEAM: usize = 100;
    let mut blobs = signature.blobs().flatten();
    let Some(directory) = blobs.find_map(|blob| blob.code_directory().ok()?) else {
        return;
    };
    let team = directory.team_id().ok().flatten();
    let team = team.filter(|team| !team.is_empty() && team.len() <= LONGEST_TEAM);
    found.team = team.map(|team| String::from_utf8_lossy(team).into_owned());

    let flags = directory.header().flags.get(BigEndian);
    let mut blobs = signature.blobs().flatten();
    let rights = blobs.find(|blob| blob.slot() == macho::CSSLOT_ENTITLEMENTS);
    let rights = rights.map_or(&[][..], |blob| blob.contents());
    let may = |right: &str| memmem::find(rights, right.as_bytes()).is_some();
    found.own_team_only = flags.intersects(macho::CS_RUNTIME | macho::CS_REQUIRE_LV)
        && !may("com.apple.security.cs.disable-library-validation");
}

/// Compares the file with the hashes of its pages in the signature.
fn is_outdated(signature: &CodeSignature<'_>, data: &[u8]) -> bool {
    /// Real files have two at most, one of them for old systems.
    const MOST: usize = 4;
    let blobs = signature.blobs().flatten();
    let mut directories = blobs
        .filter_map(|blob| blob.code_directory().ok()?)
        .take(MOST);
    directories.any(|directory| {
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
