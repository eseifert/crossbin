// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Finds the binaries in directories and packages, and what comes with them.

use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet, HashMap},
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read},
    mem,
    path::{Component, Path, PathBuf},
    rc::Rc,
};

use crate::{
    Binary, Error, Inside, Options, Version,
    archive::{Archive, Budget, CONTROL, Item, Source, Visit},
    distributions::gcc_of,
    host::Host,
    image,
    linux::glibc_version,
    manifest::{self, Manifest},
    msi, names, nsis, pyinstaller,
};

/// What `Info.plist` says about an app for macOS.
#[derive(Clone)]
pub(crate) struct App {
    /// The oldest macOS that it asks for.
    pub oldest: Version,
    /// The program that macOS starts.
    pub program: PathBuf,
}

/// Binaries that are installed together.
#[derive(Default)]
pub(crate) struct Package {
    /// The files of an archive. `None` means that they are on disk.
    pub files: Option<BTreeSet<PathBuf>>,
    /// Where the links in an archive lead to.
    links: HashMap<PathBuf, PathBuf>,
    pub host: Option<Host>,
    /// The file name, if it is an archive.
    pub name: Option<String>,
    /// The archive, or the directory that was searched.
    pub root: Option<PathBuf>,
    pub binaries: Vec<Binary>,
    /// The apps that ask for a version of macOS, by their directories.
    pub apps: BTreeMap<PathBuf, App>,
    /// What a package for a distribution asks for. `None` for all others.
    pub depends: Option<Rc<Depends>>,
    /// A wheel that needs other packages for Python.
    pub needs_wheels: bool,
    /// What an installer for Windows with a program of its own unpacks.
    of_installer: bool,
    /// An installer that says something about the Visual C++ runtime. It may install it,
    /// or ask for it.
    pub names_runtime: bool,
    /// Manifests that are files of their own, by directory and lower-cased name.
    /// For archives only.
    pub manifests: BTreeMap<(PathBuf, String), Manifest>,
    /// How often its files looked for others.
    steps: Cell<u64>,
}

impl Package {
    /// Counts steps of a search, and says whether it may go on. Thousands of files that
    /// look for thousands of others in thousands of places would take days. After that,
    /// the results are wrong, so ask [`Self::is_endless`] before using them.
    pub fn may_search(&self, steps: usize) -> bool {
        self.steps
            .set(self.steps.get().saturating_add(steps as u64));
        !self.is_endless()
    }

    /// Before searching the same once more.
    pub fn forget_steps(&self) {
        self.steps.set(0);
    }

    pub fn is_endless(&self) -> bool {
        /// Real packages need a hundredth of it, and a directory with a hundred unpacked
        /// ones a quarter.
        const MOST: u64 = 5_000_000;
        /// More for each file.
        const EACH: u64 = 200;
        self.steps.get() > MOST + EACH * self.binaries.len() as u64
    }

    pub fn of_file(binary: Binary) -> Self {
        Self {
            binaries: vec![binary],
            ..Self::default()
        }
    }

    fn of_archive(path: &Path) -> Self {
        Self {
            host: Host::of_package(path),
            name: path.file_name().map(|n| n.to_string_lossy().into_owned()),
            root: Some(path.to_owned()),
            ..Self::default()
        }
    }

    /// What `program` unpacks when it starts. What the package around it promises also
    /// counts for the files inside.
    fn of_program(program: Binary, around: &Self) -> Self {
        let own = Self::of_archive(&program.path);
        let mut package = Self {
            name: around.name.clone().or(own.name),
            depends: around.depends.clone(),
            root: own.root,
            binaries: vec![program],
            ..Self::default()
        };
        package.copy_apps(around);
        package
    }

    fn is_msi(&self) -> bool {
        let name = self.name.as_deref().unwrap_or_default();
        name.to_ascii_lowercase().ends_with(".msi")
    }

    /// Where an installer puts DLLs for all programs.
    pub fn system_dirs(&self) -> impl Iterator<Item = PathBuf> {
        let dirs: &[&str] = match self.is_msi() {
            true => &msi::SYSTEM_DIRS,
            false if self.of_installer => &[nsis::SYSTEM_DIR],
            false => &[],
        };
        let root = self.root.iter();
        root.flat_map(move |root| dirs.iter().map(|dir| root.join(dir)))
    }

    pub fn is_npm(&self) -> bool {
        let root = self.root.as_ref();
        root.is_some_and(|root| self.exists(&root.join("package/package.json")))
    }

    fn is_of_program(&self) -> bool {
        let first = self.binaries.first();
        first.is_some_and(|binary| Some(&binary.path) == self.root.as_ref())
    }

    /// Notes what the apps say that this package is inside of.
    fn copy_apps(&mut self, around: &Self) {
        let dirs = self.root.iter().flat_map(|root| root.ancestors());
        let apps = dirs.filter_map(|dir| around.apps.get_key_value(dir));
        let apps = apps.map(|(dir, app)| (dir.clone(), app.clone()));
        self.apps.extend(apps);
    }

    /// Notes what the small files say that describe others.
    fn read_text(&mut self, path: &Path, data: &mut dyn Read, budget: &Budget) -> io::Result<()> {
        if self.name.as_ref().is_some_and(|name| is_deb(name)) && path.ends_with(CONTROL) {
            let mut control = Vec::new();
            data.take(1 << 20).read_to_end(&mut control)?;
            self.depends = Some(Depends::of_deb(&String::from_utf8_lossy(&control)).into());
        }
        // No file of the package can take this place, as it comes first.
        if self.name.as_ref().is_some_and(|name| is_rpm(name))
            && self.root.as_deref() == Some(path)
            && self.depends.is_none()
        {
            let mut requirements = Vec::new();
            data.take(1 << 20).read_to_end(&mut requirements)?;
            let requirements = String::from_utf8_lossy(&requirements);
            self.depends = Some(Depends::of_rpm(&requirements).into());
        }
        if (self.is_msi() || self.of_installer) && self.root.as_deref() == Some(path) {
            let mut notes = Vec::new();
            data.take(1 << 21).read_to_end(&mut notes)?;
            let notes = String::from_utf8_lossy(&notes).to_ascii_lowercase();
            let names = ["vcredist", "vc_redist", "visual c++"];
            self.names_runtime = names.iter().any(|name| notes.contains(name));
        }
        if self.host == Some(Host::Python) && is_metadata(path) {
            let mut metadata = Vec::new();
            data.take(1 << 20).read_to_end(&mut metadata)?;
            self.needs_wheels = needs_wheels(&String::from_utf8_lossy(&metadata));
        }
        self.read_app(path, data)?;
        self.read_manifest(path, data, budget)
    }

    /// Notes what `Info.plist` says, if `path` is that of an app.
    fn read_app(&mut self, path: &Path, data: &mut dyn Read) -> io::Result<()> {
        let Some(app) = path.ancestors().nth(2).filter(|app| {
            path.ends_with("Contents/Info.plist") && app.extension().is_some_and(|e| e == "app")
        }) else {
            return Ok(());
        };
        let mut plist = Vec::new();
        data.take(1 << 20).read_to_end(&mut plist)?;
        let text = std::str::from_utf8(&plist).unwrap_or_default();
        let oldest = plist_value(text, "LSMinimumSystemVersion").and_then(|v| v.parse().ok());
        if let Some(oldest) = oldest {
            let program = plist_value(text, "CFBundleExecutable").map(OsStr::new);
            let program = program.or(app.file_stem()).unwrap_or_default();
            let program = app.join("Contents/MacOS").join(program);
            self.apps.insert(app.to_owned(), App { oldest, program });
        }
        Ok(())
    }

    /// Notes what a manifest of Windows says, if `path` is one.
    fn read_manifest(
        &mut self,
        path: &Path,
        data: &mut dyn Read,
        budget: &Budget,
    ) -> io::Result<()> {
        if is_manifest(path) {
            let mut xml = Vec::new();
            data.take(manifest::LARGEST).read_to_end(&mut xml)?;
            let manifest = Manifest::parse(&xml);
            let size = names::size(manifest.needs.iter().chain(&manifest.files));
            if let (Some(dir), Some(name)) = (path.parent(), path.file_name())
                && budget.keep(size)
            {
                let place = (dir.to_owned(), lower(name));
                self.manifests.insert(place, manifest);
            }
        }
        Ok(())
    }

    /// Reads the manifest `name` in `dir`, whatever the case of its letters.
    pub fn manifest(&self, dir: &Path, name: &str) -> Option<Manifest> {
        let name = name.to_ascii_lowercase();
        if self.files.is_some() {
            return self.manifests.get(&(dir.to_owned(), name)).cloned();
        }
        let is_it = |path: &Path| path.file_name().is_some_and(|file| lower(file) == name);
        // Opening something else than a file, such as a pipe, could wait forever.
        let mut files = (fs::read_dir(dir).ok()?.flatten())
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
            .map(|entry| entry.path());
        let file = File::open(files.find(|path| is_it(path))?).ok()?;
        let mut xml = Vec::new();
        file.take(manifest::LARGEST).read_to_end(&mut xml).ok()?;
        Some(Manifest::parse(&xml))
    }

    pub fn exists(&self, path: &Path) -> bool {
        match &self.files {
            _ if !self.may_search(1) => true,
            Some(files) => {
                files.contains(&normalize(path))
                    || !self.links.is_empty() && files.contains(&self.follow(path, 0))
            }
            None => path.exists(),
        }
    }

    /// Resolves `..` and links to directories, `depth` links after the first one.
    fn follow(&self, path: &Path, depth: usize) -> PathBuf {
        /// Links can lead in circles.
        const DEEPEST: usize = 8;
        let mut real = PathBuf::new();
        for part in path.components() {
            push(&mut real, part);
            if depth < DEEPEST
                && let Some(to) = self.links.get(&real)
                && self.may_search(1)
            {
                real = self.follow(to, depth + 1);
            }
        }
        real
    }

    /// Lower-cased names of the files in `dir`. Windows ignores case.
    pub fn names_in(&self, dir: &Path) -> BTreeSet<String> {
        match &self.files {
            // Everything in a directory follows its name.
            Some(files) => (files.range(dir.to_owned()..))
                .take_while(|file| self.may_search(1) && file.starts_with(dir))
                .filter(|file| file.parent() == Some(dir))
                .filter_map(|file| file.file_name().map(lower))
                .collect(),
            None => fs::read_dir(dir)
                .map(|entries| entries.flatten().map(|e| lower(&e.file_name())).collect())
                .unwrap_or_default(),
        }
    }

    /// Whether a path leads out of what was looked at, for example from one npm
    /// package to another.
    pub fn is_outside(&self, path: &Path) -> bool {
        let root = self.root.as_ref();
        let Some(inside) = root.and_then(|root| path.strip_prefix(root).ok()) else {
            return false;
        };
        let mut depth = 0;
        inside.components().any(|part| {
            match part {
                Component::Normal(_) => depth += 1,
                Component::ParentDir => depth -= 1,
                _ => {}
            }
            depth < 0
        })
    }
}

/// What Debian, Fedora and others install together with a package. They refuse to
/// install it alone.
#[derive(Default)]
pub(crate) struct Depends {
    /// Whether there are other packages.
    pub some: bool,
    /// Those for RPM usually name each library.
    pub libraries: BTreeSet<String>,
    /// Versions of glibc with a name instead of a number, such as `GLIBC_ABI_GNU2_TLS`.
    pub glibc_features: BTreeSet<String>,
    pub glibc: Option<Version>,
    pub gcc: Option<u32>,
}

impl Depends {
    /// Reads the file `control`.
    fn of_deb(control: &str) -> Self {
        let mut found = Self::default();
        // Long lines go on in the next one, after a space.
        let control = control.replace("\n ", " ");
        let fields = control.lines().filter_map(|line| line.split_once(':'));
        for (_, value) in fields.filter(|(name, _)| ["Depends", "Pre-Depends"].contains(name)) {
            for package in value.split(',').map(str::trim) {
                found.some |= !package.is_empty();
                let version = |name: &str| -> Option<Version> {
                    let rest = package.strip_prefix(name)?.trim_start();
                    let version = rest.strip_prefix("(>=")?.strip_suffix(')')?.trim();
                    let end = version.find(|c: char| !c.is_ascii_digit() && c != '.');
                    version[..end.unwrap_or(version.len())].parse().ok()
                };
                found.glibc = found.glibc.max(version("libc6"));
                let gcc = version("libstdc++6").max(version("libgcc-s1"));
                found.gcc = found.gcc.max(gcc.map(|version| version.major));
            }
        }
        found
    }

    /// Reads lines such as `glibc 2.28` and `libm.so.6(GLIBC_2.27)(64bit)`.
    fn of_rpm(requirements: &str) -> Self {
        let mut found = Self::default();
        for line in requirements.lines() {
            let (name, version) = line.split_once(' ').unwrap_or((line, ""));
            let (library, rest) = name.split_once('(').unwrap_or((name, ""));
            if library.contains(".so") {
                let symbol = rest.split(')').next().unwrap_or_default();
                match symbol.strip_prefix("GLIBC_").map(glibc_version) {
                    Some(None) => drop(found.glibc_features.insert(symbol.to_owned())),
                    version => found.glibc = found.glibc.max(version.flatten()),
                }
                found.gcc = found.gcc.max(gcc_of(symbol));
                found.libraries.insert(library.to_owned());
                continue;
            }
            // Such as 2.28-151.el8, or 1:12.1 with a number that comes before all else.
            let version = version
                .split_once(':')
                .map_or(version, |(_, version)| version);
            let end = version.find(|c: char| !c.is_ascii_digit() && c != '.');
            let version: Option<Version> = version[..end.unwrap_or(version.len())].parse().ok();
            match name {
                "glibc" => found.glibc = found.glibc.max(version),
                "libgcc" | "libstdc++" => {
                    found.gcc = found.gcc.max(version.map(|version| version.major));
                }
                _ => {}
            }
            // Files, and features of RPM and the system.
            let is_package =
                !name.starts_with('/') && !["config", "rpmlib", "rtld"].contains(&library);
            found.some |= is_package && !name.is_empty();
        }
        // RPM finds these versions by itself, sometimes only in a part of the files. So
        // a low one does not promise that the package works with such an old system.
        found.glibc = found.glibc.filter(|glibc| *glibc >= Options::OLDEST_GLIBC);
        found
    }
}

fn lower(name: &OsStr) -> String {
    name.to_string_lossy().to_ascii_lowercase()
}

fn is_deb(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".deb")
}

fn is_rpm(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".rpm")
}

fn is_manifest(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("manifest"))
}

/// Reads a text from `Info.plist`. Apps have it as XML; the binary format is common
/// only on phones.
fn plist_value<'a>(plist: &'a str, key: &str) -> Option<&'a str> {
    let (_, rest) = plist.split_once(&format!("<key>{key}</key>"))?;
    let value = rest.trim_start().strip_prefix("<string>")?;
    Some(value.split_once("</string>")?.0.trim())
}

/// Resolves `..` by name only.
pub(crate) fn normalize(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for part in path.components() {
        push(&mut normal, part);
    }
    normal
}

fn push(path: &mut PathBuf, part: Component<'_>) {
    match part {
        Component::CurDir => {}
        Component::ParentDir => {
            path.pop();
        }
        other => path.push(other),
    }
}

/// Whether the file describes a wheel.
fn is_metadata(path: &Path) -> bool {
    let dir = path.parent().and_then(Path::extension);
    path.ends_with("METADATA") && dir.is_some_and(|dir| dir == "dist-info")
}

/// Whether pip installs other packages along with this one.
fn needs_wheels(metadata: &str) -> bool {
    // The description follows after an empty line.
    let mut header = metadata.lines().take_while(|line| !line.is_empty());
    header.any(|line| line.starts_with("Requires-Dist:") && !line.contains("extra =="))
}

#[derive(Default)]
pub(crate) struct Found {
    pub packages: Vec<Package>,
    pub failures: Vec<(PathBuf, Error)>,
    /// Packages of other kinds, or inside of packages.
    pub unopened: Vec<PathBuf>,
}

/// Looks at a file, an archive, or everything in a directory.
pub(crate) fn find(path: &Path) -> Found {
    let path = &with_slashes(path.to_owned());
    let mut found = Found::default();
    let mut loose = Package::default();
    if path.is_dir() {
        loose.root = Some(path.to_owned());
        found.walk(path, &mut loose);
    } else if let Some(archive) = Archive::of(path) {
        found.open(path, archive);
    } else {
        let other = || match is_package(path) {
            true => Error::Unopened,
            false => Error::Unsupported,
        };
        match read_file(path).and_then(|file| file.ok_or_else(other)) {
            Ok(file) => found.add(Some(file), &mut loose, None, 0),
            Err(e) => found.failures.push((path.to_owned(), e)),
        }
    }
    found.packages.insert(0, loose);
    found
}

/// Writes a path as in archives, so that a report is the same on every system, and
/// does not mix both ways for files inside of packages. Windows accepts this, except
/// in paths that begin with `\\?\`.
pub(crate) fn with_slashes(path: PathBuf) -> PathBuf {
    match path.to_str() {
        Some(text) if cfg!(windows) && !text.starts_with(r"\\?\") => text.replace('\\', "/").into(),
        _ => path,
    }
}

/// A package, and where its bytes come from.
enum Contents<'a> {
    Archive(Archive, Source<'a>),
    PyInstaller(pyinstaller::Archive, &'a [u8]),
    Nsis(nsis::Installer, &'a [u8]),
}

impl Contents<'_> {
    fn each_file(self, budget: &Budget, visit: Visit<'_>) -> Result<(), Error> {
        match self {
            Self::Archive(archive, source) => archive.each_file(source, budget, visit),
            Self::PyInstaller(archive, program) => archive.each_file(program, budget, visit),
            Self::Nsis(installer, program) => installer.each_file(program, budget, visit),
        }
    }
}

impl Found {
    fn walk(&mut self, dir: &Path, loose: &mut Package) {
        let entries = fs::read_dir(dir).and_then(|entries| {
            let mut entries = entries.collect::<io::Result<Vec<_>>>()?;
            entries.sort_by_key(|entry| entry.file_name());
            Ok(entries)
        });
        let entries = match entries {
            Ok(entries) => entries,
            Err(e) => return self.failures.push((dir.to_owned(), e.into())),
        };
        for entry in entries {
            let path = with_slashes(entry.path());
            // Does not follow links, which could lead in circles.
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => self.walk(&path, loose),
                Ok(kind) if kind.is_file() => match Archive::of(&path) {
                    Some(archive) => self.open(&path, archive),
                    None if is_package(&path) => self.unopened.push(path),
                    None => {
                        let app =
                            File::open(&path).and_then(|mut file| loose.read_app(&path, &mut file));
                        match app.map_err(Error::from).and_then(|()| read_file(&path)) {
                            Ok(file) => self.add(file, loose, None, 0),
                            Err(e) => self.failures.push((path, e)),
                        }
                    }
                },
                Ok(_) => {}
                Err(e) => self.failures.push((path, e.into())),
            }
        }
    }

    fn open(&mut self, path: &Path, archive: Archive) {
        let file = File::open(path).and_then(|file| Ok((file.metadata()?.len(), file)));
        match file {
            Ok((size, file)) => {
                let budget = Budget::new(size);
                let contents = Contents::Archive(archive, Source::File(file));
                self.open_package(Package::of_archive(path), contents, &budget, 0);
            }
            Err(e) => self.failures.push((path.to_owned(), e.into())),
        }
    }

    /// Adds a file to its package, and opens it if it is a program with files inside.
    /// Then, these belong to this program only. `depth` and `budget` are those of a
    /// package in the same place.
    fn add(
        &mut self,
        file: Option<(Binary, Vec<u8>)>,
        package: &mut Package,
        budget: Option<&Budget>,
        depth: usize,
    ) {
        let Some((mut program, mut data)) = file else {
            return;
        };
        if budget.is_some_and(|budget| !budget.keep(program.size())) {
            return;
        }
        let can_open = |inside: &mut Inside| match inside {
            _ if depth > DEEPEST => false,
            Inside::PyInstaller(archive) => !archive.incomplete,
            Inside::Nsis(_) | Inside::SevenZip(_) => true,
            Inside::Unknown => false,
        };
        let Some(inside) = program.inside.take_if(can_open) else {
            return package.binaries.push(program);
        };
        let own = Budget::new(data.len() as u64);
        let budget = budget.unwrap_or(&own);
        let mut package = Package::of_program(program, package);
        package.of_installer = !matches!(inside, Inside::PyInstaller(_));
        let contents = match inside {
            Inside::PyInstaller(archive) => Contents::PyInstaller(archive, &data),
            Inside::Nsis(installer) => Contents::Nsis(installer, &data),
            Inside::SevenZip(start) => {
                let archive = mem::take(&mut data).split_off(start);
                Contents::Archive(Archive::SevenZip, Source::Memory(archive))
            }
            Inside::Unknown => return self.packages.push(package),
        };
        self.open_package(package, contents, budget, depth);
    }

    /// `depth` says how many packages this one is inside of.
    fn open_package(
        &mut self,
        mut package: Package,
        contents: Contents<'_>,
        budget: &Budget,
        depth: usize,
    ) {
        let mut files = BTreeSet::new();
        let mut links = HashMap::new();
        let first = self.packages.len();
        let package_path = &package.root.clone().unwrap_or_default();
        let start: PathBuf = package_path.components().collect();
        let result = contents.each_file(budget, &mut |name, item| {
            // For the set of files and what belongs to it.
            const MORE: usize = 100;
            if !budget.keep(start.as_os_str().len() + name.as_os_str().len() + MORE) {
                return;
            }
            let inside = name
                .components()
                .filter(|c| matches!(c, Component::Normal(_)));
            let mut path = start.clone();
            path.extend(inside);
            let path = with_slashes(path);
            // The program at the beginning of an AppImage has no name of its own.
            let is_itself = path == *package_path;
            if let Item::Link(Some(to)) = &item
                && let Some(dir) = path.parent()
                && to.is_relative()
                && budget.keep(path.as_os_str().len() + to.as_os_str().len() + MORE)
            {
                links.insert(path.clone(), dir.join(to));
            }
            if let Item::File { data, executable } = item {
                let inner = Archive::of(&path).filter(|_| depth < DEEPEST);
                match inner.filter(|_| !is_itself) {
                    Some(archive) => {
                        let contents = Contents::Archive(archive, Source::Stream(data));
                        let package = Package::of_archive(&path);
                        self.open_package(package, contents, budget, depth + 1);
                    }
                    None if is_package(&path) && !is_itself => {
                        self.unopened.push(path.clone());
                    }
                    None => match package.read_text(&path, data, budget) {
                        Ok(()) => match read(&path, data, LARGEST_IN_ARCHIVE) {
                            Ok(mut file) => {
                                if let Some((binary, _)) = &mut file {
                                    binary.executable = executable;
                                }
                                self.add(file, &mut package, Some(budget), depth + 1);
                            }
                            Err(e) => self.failures.push((path.clone(), e)),
                        },
                        Err(e) => self.failures.push((path.clone(), e.into())),
                    },
                }
            }
            files.insert(path);
        });
        match result.and_then(|()| budget.check()) {
            Ok(()) => {}
            // The report about the program says so.
            Err(Error::Unopened) if package.of_installer => {
                if let Some(program) = package.binaries.first_mut() {
                    program.inside = Some(Inside::Unknown);
                }
            }
            Err(Error::Unopened) => self.unopened.push(package_path.clone()),
            Err(e) => self.failures.push((package_path.clone(), e)),
        }
        package.links = links;
        package.files = Some(files);
        // The description of an app often comes after its program.
        for inner in self.packages.iter_mut().skip(first) {
            if inner.is_of_program() {
                inner.copy_apps(&package);
            }
        }
        self.packages.push(package);
    }
}

/// So many packages can be inside of each other: a wheel in an archive in the
/// download of a build, for example.
const DEEPEST: usize = 3;

/// Small archives can contain endless files.
const LARGEST_IN_ARCHIVE: u64 = 1 << 30;

fn read_file(path: &Path) -> Result<Option<(Binary, Vec<u8>)>, Error> {
    read(path, &mut File::open(path)?, u64::MAX)
}

/// Returns `None` for anything but Windows, macOS and Linux binaries, after having
/// read only the beginning of most files.
fn read(
    path: &Path,
    data: &mut dyn Read,
    largest: u64,
) -> Result<Option<(Binary, Vec<u8>)>, Error> {
    let mut bytes = Vec::new();
    data.take(4).read_to_end(&mut bytes)?;
    let known = bytes.starts_with(b"MZ")
        || [
            b"\xfe\xed\xfa\xce",
            b"\xfe\xed\xfa\xcf",
            b"\xce\xfa\xed\xfe",
            b"\xcf\xfa\xed\xfe",
            b"\xca\xfe\xba\xbe",
            b"\xca\xfe\xba\xbf",
            b"\x7fELF",
        ]
        .iter()
        .any(|magic| bytes == *magic);
    if !known {
        return Ok(None);
    }
    image::read_rest(&mut bytes, data, largest)?;
    if bytes.len() as u64 == largest {
        return Err(Error::TooLarge);
    }
    match Binary::parse(path, &bytes) {
        Err(Error::Unsupported) => Ok(None),
        result => result.map(|binary| Some((binary, bytes))),
    }
}

/// Whether the file is a package that may contain binaries, going by its name.
fn is_package(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.to_ascii_lowercase();
    [".appx", ".flatpak", ".msix", ".pkg", ".rar", ".snap"]
        .iter()
        .any(|suffix| name.ends_with(suffix))
        || Archive::of(path).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_if_a_package_needs_too_much_memory() {
        let mut tar = tar::Builder::new(Vec::new());
        for name in ["a", "b"] {
            let mut header = tar::Header::new_gnu();
            header.set_size(0);
            tar.append_data(&mut header, name, io::empty()).unwrap();
        }
        let tar = tar.into_inner().unwrap();
        // What is left is enough for no file, for one, and for both.
        for (left, files) in [(50, 0), (150, 1), (1000, 2)] {
            let budget = Budget::new(0);
            assert!(budget.keep((1 << 28) - left));
            let mut found = Found::default();
            let mut data = &tar[..];
            let contents = Contents::Archive(
                Archive::Tar(crate::archive::Compression::None),
                Source::Stream(&mut data),
            );
            found.open_package(
                Package::of_archive(Path::new("a.tar")),
                contents,
                &budget,
                0,
            );
            assert_eq!(
                found.packages[0].files.as_ref().map(BTreeSet::len),
                Some(files)
            );
            assert_eq!(found.failures.len(), usize::from(files < 2));
        }
    }

    #[test]
    fn knows_whether_a_wheel_needs_others() {
        let header = "Metadata-Version: 2.1\nName: a\n";
        let extra = "Requires-Dist: pytest; extra == \"tests\"\n";
        assert!(needs_wheels(&format!("{header}Requires-Dist: torch>=2\n")));
        for text in ["", extra, "\nRequires-Dist: torch\n"] {
            assert!(!needs_wheels(&format!("{header}{text}")), "{text:?}");
        }
        assert!(is_metadata(Path::new("a.whl/a-1.dist-info/METADATA")));
        assert!(!is_metadata(Path::new("a.whl/a/METADATA")));
    }

    #[test]
    fn reads_what_a_package_for_debian_asks_for() {
        let control = "Package: a\nDepends: libc6 (>= 2.4), libfoo1 | libfoo2,\n \
            libc6 (>= 2.31), libstdc++6 (>= 12.1.0-5~)\nPre-Depends: libc6 (>= 2.17)\n";
        let found = Depends::of_deb(control);
        assert_eq!(found.glibc, Some(Version::new(2, 31, 0)));
        assert_eq!((found.gcc, found.some), (Some(12), true));
        let found = Depends::of_deb("Depends: libc6, libc6-dev (>= 3)\n");
        assert_eq!((found.glibc, found.gcc, found.some), (None, None, true));
        assert!(!Depends::of_deb("Package: a\nDepends:\n").some);
    }

    #[test]
    fn reads_the_requirements_of_a_package_for_rpm() {
        let names = |found: &BTreeSet<String>| found.iter().cloned().collect::<Vec<_>>().join(" ");
        let found = Depends::of_rpm(
            "/bin/sh \nrpmlib(PayloadIsZstd) 5.4.18-1\nconfig(a) 1\nrtld(GNU_HASH) \n\
             libc.so.6()(64bit) \nlibc.so.6(GLIBC_2.9)(64bit) \nlibm.so.6(GLIBC_2.29)(64bit) \n\
             libc.so.6(GLIBC_ABI_GNU2_TLS)(64bit) \nlibstdc++.so.6(GLIBCXX_3.4.30)(64bit) \n",
        );
        assert_eq!(found.glibc, Some(Version::new(2, 29, 0)));
        assert_eq!(found.gcc, Some(12));
        assert_eq!(
            names(&found.libraries),
            "libc.so.6 libm.so.6 libstdc++.so.6"
        );
        assert_eq!(names(&found.glibc_features), "GLIBC_ABI_GNU2_TLS");
        assert!(!found.some);

        let found = Depends::of_rpm("glibc 0:2.36-4.el9\nlibstdc++ 13.1\nlibfoo(x86-64)\n");
        assert_eq!(found.glibc, Some(Version::new(2, 36, 0)));
        assert_eq!(found.gcc, Some(13));
        assert!(found.some && found.libraries.is_empty());

        // Nobody promises that.
        let found = Depends::of_rpm("libc.so.6(GLIBC_2.2.5)(64bit) \n");
        assert_eq!(found.glibc, None);
    }

    #[test]
    fn resolves_paths_in_archives() {
        for (path, normal) in [
            ("a.zip/bin/../lib/x.dylib", "a.zip/lib/x.dylib"),
            ("a.zip/./x.dylib", "a.zip/x.dylib"),
            ("a.zip/x.dylib", "a.zip/x.dylib"),
        ] {
            assert_eq!(normalize(Path::new(path)), Path::new(normal));
        }
    }
}
