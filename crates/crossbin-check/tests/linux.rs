// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Checks files for Linux, alone and next to others.

#[path = "binaries/app_image.rs"]
mod app_image;
mod binaries;
#[path = "binaries/pyinstaller.rs"]
mod pyinstaller;

use std::{collections::BTreeSet, fs, io::Write, slice::from_ref};

use binaries::elf::{ARM64, File};
use crossbin_check::{Checked, Error, Gap, Options, Role, Severity, Version, check_all};
use pyinstaller::pyinstaller;

const LOADER: &str = "/lib64/ld-linux-x86-64.so.2";
const C_LIBRARY: &[&str] = &["libc.so.6"];

/// Checks the files in a directory with that name.
fn check_dir(name: &str, files: &[(&str, File<'_>)], min_glibc: Option<Version>) -> Checked {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join(name);
    for (name, file) in files {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, file.build()).unwrap();
    }
    let options = Options {
        min_glibc,
        ..Options::default()
    };
    check_all(&root, &options)
}

type Found = Vec<(String, &'static str, Severity)>;

fn findings(checked: &Checked) -> Found {
    let found = checked.reports.iter().flat_map(|report| {
        let name = report.path.file_name().unwrap().to_string_lossy();
        let findings = report.findings.iter();
        findings.map(move |finding| (name.to_string(), finding.rule, finding.severity))
    });
    found.collect()
}

fn found(files: &[(&str, File<'_>)]) -> Found {
    findings(&check_dir("package", files, None))
}

/// The findings of one file.
fn rules(file: File<'_>) -> Vec<(&'static str, Severity)> {
    let found = found(&[("file", file)]);
    found
        .into_iter()
        .map(|(_, rule, how)| (rule, how))
        .collect()
}

fn expect(file: &str, rule: &'static str, severity: Severity) -> (String, &'static str, Severity) {
    (file.to_owned(), rule, severity)
}

#[test]
fn compares_the_version_of_glibc() {
    let wants = |version| File {
        interpreter: LOADER,
        needed: C_LIBRARY,
        wanted: match version {
            "2.28" => &[("libc.so.6", "GLIBC_2.2.5"), ("libc.so.6", "GLIBC_2.28")],
            "2.34" => &[("libc.so.6", "GLIBC_2.34"), ("libc.so.6", "GLIBC_2.4")],
            "relr" => &[("libc.so.6", "GLIBC_ABI_DT_RELR")],
            _ => &[("libc.so.6", "GLIBC_PRIVATE")],
        },
        functions: &[("stat", 0), ("lstat", 0)],
        ..File::default()
    };
    let error = [("linux-glibc-too-new", Severity::Error)];
    assert_eq!(rules(wants("2.28")), []);
    assert_eq!(rules(wants("2.34")), error);
    assert_eq!(rules(wants("relr")), error);
    let unclear = [("linux-glibc-too-new", Severity::Warning)];
    assert_eq!(rules(wants("private")), unclear);

    let with = |oldest| check_dir("a", &[("app", wants("2.34"))], Some(oldest));
    assert_eq!(findings(&with(Version::new(2, 34, 0))), []);
    let checked = with(Version::new(2, 17, 0));
    let finding = &checked.reports[0].findings[0];
    assert_eq!(finding.message, "needs glibc 2.34, but 2.17 has to work");
    assert_eq!(finding.functions, ["stat", "lstat"]);

    // LoongArch is younger than the oldest version.
    let young = File {
        machine: 258,
        ..wants("relr")
    };
    assert_eq!(rules(young), []);
}

#[test]
fn believes_the_name_of_a_wheel() {
    let library = File {
        needed: C_LIBRARY,
        wanted: &[("libc.so.6", "GLIBC_2.25")],
        ..File::default()
    };
    let library = library.build();
    let dir = tempfile::tempdir().unwrap();
    let found = |tags: &str| {
        let path = dir.path().join(format!("a-1.0-cp312-cp312-{tags}.whl"));
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("a.so", options).unwrap();
        zip.write_all(&library).unwrap();
        zip.finish().unwrap();
        findings(&check_all(&path, &Options::default())).len()
    };
    assert_eq!(found("manylinux_2_17_x86_64.manylinux2014_x86_64"), 1);
    assert_eq!(found("manylinux2014_x86_64"), 1);
    assert_eq!(found("manylinux_2_25_x86_64"), 0);
    assert_eq!(found("linux_x86_64"), 0);
}

/// A package for Debian with these files and this list of dependencies.
fn deb(depends: &str, files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let tar = |files: &[(&str, Vec<u8>)]| {
        let mut tar = tar::Builder::new(Vec::new());
        for (name, data) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            tar.append_data(&mut header, name, &data[..]).unwrap();
        }
        tar.into_inner().unwrap()
    };
    let control = format!("Package: a\n{depends}\n").into_bytes();
    let mut package = b"!<arch>\n".to_vec();
    for (name, data) in [
        ("debian-binary", b"2.0\n5".to_vec()),
        ("control.tar", tar(&[("./control", control)])),
        ("data.tar", tar(files)),
    ] {
        let size = data.len();
        package
            .extend(format!("{name:16}{:12}{:6}{:6}{:8}{size:<10}`\n", 0, 0, 0, 100_644).bytes());
        package.extend(data);
        package.resize(package.len().next_multiple_of(2), b'\n');
    }
    package
}

#[test]
fn believes_the_dependencies_of_a_package_for_debian() {
    let check = |depends: &str, runpath| {
        let app = File {
            interpreter: LOADER,
            needed: &["liba.so.1", "libssl.so.3", "libX11.so.6", "libc.so.6"],
            runpath,
            wanted: &[
                ("libc.so.6", "GLIBC_2.34"),
                ("libstdc++.so.6", "GLIBCXX_3.4.30"),
            ],
            ..File::default()
        };
        let library = File {
            soname: "liba.so.1",
            ..File::default()
        };
        let files = [
            ("./usr/bin/app", app.build()),
            ("./usr/lib/x86_64-linux-gnu/liba.so.1", library.build()),
        ];
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a_1.0_amd64.deb");
        fs::write(&path, deb(depends, &files)).unwrap();
        check_all(&path, &Options::default())
    };
    let good = check(
        "Depends: libssl3, libx11-6, libc6 (>= 2.34), libstdc++6 (>= 12)",
        "",
    );
    assert_eq!(findings(&good), []);
    let others = ["libX11.so.6", "libssl.so.3"].map(str::to_owned);
    let gap = Gap::DependencyLibraries(others.into());
    assert_eq!(good.reports[0].not_checked, [gap]);

    let bad = check("Depends: libssl3, libc6 (>= 2.31)", "");
    let error = |rule| expect("app", rule, Severity::Error);
    let versions = ["linux-glibc-too-new", "linux-libstdcxx-too-new"].map(error);
    assert_eq!(findings(&bad), versions);
    let message = "needs glibc 2.34, but the package only asks for 2.31";
    assert_eq!(bad.reports[0].findings[0].message, message);

    // Without dependencies, nothing brings the libraries along.
    let missing = expect("app", "linux-missing-library", Severity::Warning);
    assert!(findings(&check("Section: misc", "")).contains(&missing));
}

/// An AppImage with a program that is too new, and a large library.
fn sample_app_image() -> Vec<u8> {
    let app = File {
        interpreter: LOADER,
        needed: &["liba.so.1"],
        runpath: "$ORIGIN/../lib",
        wanted: &[("libc.so.6", "GLIBC_2.34")],
        ..File::default()
    };
    let library = File {
        soname: "liba.so.1",
        ..File::default()
    };
    let mut library = library.build();
    library.resize(10_000, 1);
    let files = [
        ("AppRun", b"-> usr/bin/app".to_vec()),
        ("usr/bin/app", app.build()),
        ("usr/lib", b"-> share/lib".to_vec()),
        ("usr/notes.txt", b"notes".to_vec()),
        ("usr/share/lib/liba.so.1", library),
    ];
    app_image::build(&File::default().build(), &files)
}

#[test]
fn opens_app_images() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a-x86_64.AppImage");
    fs::write(&path, sample_app_image()).unwrap();
    let checked = check_all(&path, &Options::default());
    assert!(checked.failures.is_empty(), "{:?}", checked.failures);
    let too_new = expect("app", "linux-glibc-too-new", Severity::Error);
    assert_eq!(findings(&checked), [too_new]);
    let paths: Vec<_> = checked.reports.iter().map(|report| &report.path).collect();
    let usr = path.join("usr");
    let app = usr.join("bin").join("app");
    let library = usr.join("share").join("lib").join("liba.so.1");
    assert_eq!(paths, [&path, &app, &library]);
    assert_eq!(checked.reports[0].not_checked, []);

    // Old ones begin with a program that loads a library of the system.
    let mut old = sample_app_image();
    let page = b"libfuse.so.2\0";
    old[64 + 3 * 56..][..page.len()].copy_from_slice(page);
    let old_path = dir.path().join("old.appimage");
    fs::write(&old_path, old).unwrap();
    let checked = check_all(&old_path, &Options::default());
    let old = expect("old.appimage", "linux-needs-fuse2", Severity::Warning);
    assert_eq!(findings(&checked)[0], old);

    // Without its name, it is a program like any other.
    let renamed = dir.path().join("a");
    fs::rename(&path, &renamed).unwrap();
    let checked = check_all(&renamed, &Options::default());
    assert_eq!(checked.reports[0].not_checked, [Gap::AppImageFiles]);
    assert_eq!(checked.reports.len(), 1);

    // Another kind of image is not opened, but the program still is checked.
    let mut other = sample_app_image();
    let start = File::default().build().len();
    other[start] = b'D';
    fs::write(&path, other).unwrap();
    let checked = check_all(&path, &Options::default());
    assert_eq!(checked.reports[0].not_checked, [Gap::AppImageFiles]);
    assert_eq!(checked.reports.len(), 1);
}

#[test]
fn stops_at_endless_lists() {
    let names: Vec<_> = (0..2001).map(|number| format!("lib{number}.so")).collect();
    let names: Vec<_> = names.iter().map(String::as_str).collect();
    let paths = names.join(":");
    let is_too_much = |needed, runpath| {
        let file = File {
            needed,
            runpath,
            ..File::default()
        };
        let checked = check_dir("a", &[("a.so", file)], None);
        matches!(checked.failures[..], [(_, Error::Malformed(_))])
    };
    assert!(!is_too_much(&names[..2000], ""));
    assert!(is_too_much(&names, ""));
    assert!(is_too_much(&[], &paths));
}

#[test]
fn survives_damaged_app_images() {
    let is_told = |checked: &Checked| {
        let mut gaps = checked
            .reports
            .iter()
            .flat_map(|report| &report.not_checked);
        !checked.failures.is_empty() || gaps.any(|gap| *gap == Gap::AppImageFiles)
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.AppImage");
    let good = sample_app_image();
    let start = File::default().build().len();
    let mut complete = 0;
    for place in start..good.len() {
        let mut bad = good.clone();
        bad[place] ^= 0xff;
        fs::write(&path, bad).unwrap();
        let checked = check_all(&path, &Options::default());
        complete += usize::from(!is_told(&checked));
    }
    // Times and permissions do not matter, for example.
    assert!(
        complete > 0 && complete < (good.len() - start) / 2,
        "{complete}"
    );
    for size in (start..good.len()).step_by(7) {
        fs::write(&path, &good[..size]).unwrap();
        let checked = check_all(&path, &Options::default());
        assert!(is_told(&checked), "{size}");
    }
}

#[test]
fn compares_the_cpp_library() {
    let library = |version| File {
        needed: &["libstdc++.so.6", "libc.so.6"],
        wanted: version,
        ..File::default()
    };
    let new = &[("libstdc++.so.6", "GLIBCXX_3.4.30")];
    let error = [("linux-libstdcxx-too-new", Severity::Error)];
    assert_eq!(rules(library(new)), error);
    let old = &[("libstdc++.so.6", "GLIBCXX_3.4.25")];
    assert_eq!(rules(library(old)), []);

    let shipped = |offers| File {
        soname: "libstdc++.so.6",
        offers,
        ..File::default()
    };
    let with = |offers| found(&[("app.so", library(new)), ("lib.so", shipped(offers))]);
    assert_eq!(with(&["GLIBCXX_3.4.30"]), []);
    let wrong = [expect("app.so", "linux-wrong-library", Severity::Error)];
    assert_eq!(with(&["GLIBCXX_3.4.29"]), wrong);
}

#[test]
fn looks_into_the_folder_of_pyinstaller() {
    let loader = File {
        interpreter: LOADER,
        ..File::default()
    };
    let extension = File {
        needed: &["liba.so.1"],
        ..File::default()
    };
    let library = File {
        soname: "liba.so.1",
        ..File::default()
    };
    // The program tells the system to look at the top, but only for names of files.
    for (name, gaps) in [("liba.so.1", 0), ("other.so", 1), ("a/liba.so.1", 1)] {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("_internal");
        fs::create_dir_all(folder.join("a")).unwrap();
        let option = [(b'o', "pyi-contents-directory _internal", vec![])];
        fs::write(dir.path().join("app"), pyinstaller(loader.build(), &option)).unwrap();
        fs::write(folder.join("a/x.so"), extension.build()).unwrap();
        fs::write(folder.join(name), library.build()).unwrap();
        let checked = check_all(dir.path(), &Options::default());
        assert_eq!(findings(&checked), []);
        let gaps = vec![Gap::LibraryPath; gaps];
        for report in &checked.reports {
            let name = report.path.file_name().unwrap();
            let is_program = name == "app";
            let role = [Role::Library, Role::Program][usize::from(is_program)].clone();
            assert_eq!(report.role, role);
            assert_eq!(
                report.not_checked,
                if name == "x.so" { &gaps[..] } else { &[] }
            );
        }
    }
}

#[test]
fn looks_for_libraries_in_programs_of_pyinstaller() {
    let program = |name: &'static str| {
        let loader = File {
            interpreter: LOADER,
            ..File::default()
        };
        let extension = File {
            needed: &["liba.so.1", "libssl.so.3"],
            wanted: &[("libc.so.6", "GLIBC_2.34")],
            ..File::default()
        };
        let library = File {
            soname: "liba.so.1",
            ..File::default()
        };
        let files = [
            (b'b', "lib-dynload/x.so", extension.build()),
            (b'b', name, library.build()),
        ];
        pyinstaller(loader.build(), &files)
    };
    let dir = tempfile::tempdir().unwrap();
    let check = |name: &str, data| {
        let path = dir.path().join(name);
        fs::write(&path, data).unwrap();
        check_all(&path, &Options::default())
    };
    let error = expect("x.so", "linux-glibc-too-new", Severity::Error);
    let missing = expect("x.so", "linux-missing-library", Severity::Warning);
    for (name, gaps) in [("liba.so.1", 0), ("a/liba.so.1", 1)] {
        let checked = check("app", program(name));
        assert_eq!(findings(&checked), [error.clone(), missing.clone()]);
        assert_eq!(checked.reports[1].not_checked, vec![Gap::LibraryPath; gaps]);
    }
    // The package around it installs the others.
    let files = [("./usr/bin/app", program("liba.so.1"))];
    let depends = "Depends: libssl3, libc6 (>= 2.34)";
    let checked = check("a_1.0_amd64.deb", deb(depends, &files));
    assert_eq!(findings(&checked), []);
    assert_eq!(checked.reports.len(), 3);
}

#[test]
fn looks_for_libraries() {
    let program = |needed, runpath| File {
        interpreter: LOADER,
        needed,
        runpath,
        ..File::default()
    };
    let library = |soname| File {
        soname,
        ..File::default()
    };
    let missing = expect("app", "linux-missing-library", Severity::Warning);
    let own = |runpath| {
        let app = ("bin/app", program(&["liba.so.1", "libGL.so.1"], runpath));
        check_dir("a", &[app, ("lib/liba.so.1", library("liba.so.1"))], None)
    };
    let named = |library_dir: &str| {
        let app = ("bin/app", program(&["$ORIGIN/../lib/liba.so.1"], ""));
        let path = format!("{library_dir}/liba.so.1");
        check_dir("a", &[app, (&path, library("liba.so.1"))], None)
    };
    let checked = named("lib");
    assert_eq!(findings(&checked), []);
    assert_eq!(checked.reports[0].not_checked, []);
    assert!(matches!(checked.reports[1].role, Role::Linked { .. }));
    let checked = named("other");
    assert_eq!(findings(&checked), from_ref(&missing));
    let graphics = Gap::SystemLibraries(BTreeSet::from(["libGL.so.1"]));
    let checked = own("$ORIGIN/../lib");
    assert_eq!(findings(&checked), []);
    assert_eq!(checked.reports[0].not_checked, from_ref(&graphics));
    // Perhaps a script tells the program where the library is.
    let checked = own("");
    assert_eq!(findings(&checked), []);
    // Unless its file has another name. Libraries can work with that.
    let renamed = |user, name| {
        let user = File {
            interpreter: user,
            ..program(&["liba.so.1"], "$ORIGIN")
        };
        findings(&check_dir(
            "a",
            &[("app", user), (name, library("liba.so.1"))],
            None,
        ))
    };
    assert_eq!(renamed(LOADER, "liba.so.1.2"), from_ref(&missing));
    assert_eq!(renamed(LOADER, "liba.so.1"), []);
    assert_eq!(renamed("", "liba.so.1.2"), []);
    let gaps = [Gap::LibraryPath, graphics];
    assert_eq!(checked.reports[0].not_checked, gaps);

    let alone = |needed| found(&[("app", program(needed, ""))]);
    assert_eq!(alone(&["libgone.so.3"]), from_ref(&missing));
    let path = [expect("app", "linux-foreign-library", Severity::Error)];
    assert_eq!(alone(&["/home/me/libp.so"]), path);

    // A library for another processor does not help.
    let foreign = File {
        machine: ARM64,
        ..library("liba.so.1")
    };
    let app = ("app", program(&["liba.so.1"], ""));
    assert_eq!(found(&[app, ("liba.so.1", foreign)]), [missing]);

    // Python loads its modules, and so is there. Programs have to find it.
    let python: &[&str] = &["libpython3.14.so.1.0"];
    let module = File {
        needed: python,
        ..File::default()
    };
    assert_eq!(rules(module), []);
    assert_eq!(alone(python).len(), 1);
}

#[test]
fn notices_programs_that_only_start_on_similar_systems() {
    let program = |interpreter, needed| File {
        interpreter,
        needed,
        ..File::default()
    };
    let foreign = |severity| [("linux-foreign-interpreter", severity)];
    let nix = "/nix/store/abc-glibc-2.40/lib/ld-linux-x86-64.so.2";
    assert_eq!(rules(program(nix, C_LIBRARY)), foreign(Severity::Error));
    let relative = rules(program("ld-linux-x86-64.so.2", C_LIBRARY));
    assert_eq!(relative, foreign(Severity::Warning));

    let musl = || program("/lib/ld-musl-x86_64.so.1", &["libc.musl-x86_64.so.1"]);
    assert_eq!(rules(musl()), [("linux-needs-musl", Severity::Warning)]);
    let named = check_dir("package", &[("app-musl/app", musl())], None);
    assert_eq!(findings(&named), []);

    let android = program("/system/bin/linker64", &["libc.so", "liblog.so"]);
    let checked = check_dir("a", &[("app", android)], None);
    assert_eq!(findings(&checked), []);
    let gap = Gap::OtherSystem("Android");
    assert_eq!(checked.reports[0].not_checked, [gap]);
}

#[test]
fn notices_what_the_loader_refuses() {
    let stack = || File {
        needed: C_LIBRARY,
        executable_stack: true,
        ..File::default()
    };
    let error = [("linux-executable-stack", Severity::Error)];
    assert_eq!(rules(stack()), error);
    let user = File {
        interpreter: LOADER,
        needed: &["liba.so"],
        ..File::default()
    };
    // Loaded at the start, it still works.
    let warning = expect("liba.so", "linux-executable-stack", Severity::Warning);
    assert_eq!(found(&[("app", user), ("liba.so", stack())]), [warning]);

    let small = |machine| File {
        machine,
        page: 0x1000,
        ..File::default()
    };
    assert_eq!(rules(small(ARM64)), [("linux-page-size", Severity::Error)]);
    assert_eq!(rules(small(binaries::elf::X86_64)), []);
    // Newer versions of glibc look closer, and see that the file fits.
    let new = Some(Version::new(2, 35, 0));
    assert_eq!(findings(&check_dir("a", &[("a", small(ARM64))], new)), []);
}

#[test]
fn notices_parts_that_no_system_can_load() {
    let library = || File {
        needed: C_LIBRARY,
        empty_part: Some(0x1000 + 0x68),
        ..File::default()
    };
    let error = [("linux-page-size", Severity::Error)];
    assert_eq!(rules(library()), error);
    let whole = File {
        empty_part: Some(0x3000),
        ..library()
    };
    assert_eq!(rules(whole), []);
    // Linux itself and musl leave out the parts that are empty.
    let program = File {
        interpreter: LOADER,
        ..library()
    };
    assert_eq!(rules(program), []);
    let musl = File {
        needed: &["libc.musl-x86_64.so.1"],
        ..library()
    };
    assert_eq!(rules(musl), [("linux-needs-musl", Severity::Warning)]);
}

#[test]
fn notices_an_allocator_for_small_pages() {
    let check = |machine, pages: u32| {
        // cmp x0, #pages, lsl #12; b.ls behind; adrp x0, here; add x0, x0, #text
        let mut file = File {
            machine,
            needed: C_LIBRARY,
            ..File::default()
        }
        .build();
        let text = file.len() as u32;
        file.extend(b"<jemalloc>: Unsupported system page size\n");
        file.resize(file.len().next_multiple_of(4), 0);
        assert!(file.len() < 0xff0);
        let code = [
            0xf140_001f | pages << 10,
            0x5400_0069,
            0x9000_0000,
            0x9100_0000 | text << 10,
        ];
        file.extend(code.map(u32::to_le_bytes).as_flattened());
        let size = file.len() as u64;
        for at in [64 + 32, 64 + 40] {
            file[at..at + 8].copy_from_slice(&size.to_le_bytes());
        }
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a.so"), file).unwrap();
        let checked = check_all(dir.path(), &Options::default());
        let findings = checked.reports[0].findings.iter();
        findings
            .map(|finding| finding.message.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        check(ARM64, 1),
        [
            "contains jemalloc for memory pages of up to 4 KiB, but some ARM systems have up to 64 KiB"
        ]
    );
    assert_eq!(check(ARM64, 16), [""; 0]);
    assert_eq!(check(binaries::elf::X86_64, 1), [""; 0]);
}

#[test]
fn believes_what_go_says_about_the_processor() {
    let check = |level: char, instructions| {
        let mut file = File {
            interpreter: LOADER,
            needed: C_LIBRARY,
            instructions,
            ..File::default()
        }
        .build();
        let settings = format!("build\tGOAMD64=v{level}\n");
        file.extend(b"\xff Go buildinf:\x08\x02");
        file.extend([0; 16]);
        file.extend(b"\x06go1.27");
        file.push(settings.len() as u8);
        file.extend(settings.bytes());
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("app"), file).unwrap();
        let checked = check_all(dir.path(), &Options::default());
        let findings = checked.reports[0].findings.iter();
        let lines = findings.map(|f| (f.severity, f.fix.as_ref().unwrap().line.clone()));
        lines.collect::<Vec<_>>()
    };
    let go = |severity| vec![(severity, "GOAMD64=v1".to_owned())];
    assert_eq!(check('1', 0), []);
    assert_eq!(check('2', 0), go(Severity::Warning));
    assert_eq!(check('3', 0), go(Severity::Error));
    assert_eq!(check('3', 0b111), go(Severity::Error));
    // The parts in C need more than those in Go.
    let of_system = [(Severity::Error, "runs-on: ubuntu-24.04".to_owned())];
    assert_eq!(check('1', 0b111), of_system);
}

#[test]
fn notices_what_only_new_processors_can_run() {
    let app = |instructions| File {
        interpreter: LOADER,
        needed: C_LIBRARY,
        instructions,
        ..File::default()
    };
    let finding = |severity| [("linux-cpu-too-new", severity)];
    assert_eq!(rules(app(0b1)), []);
    assert_eq!(rules(app(0b11)), finding(Severity::Warning));
    assert_eq!(rules(app(0b111)), finding(Severity::Error));
    // The linker also sets a bit alone.
    assert_eq!(rules(app(0b1001)), finding(Severity::Error));
    let library = File {
        interpreter: "",
        ..app(0b111)
    };
    assert_eq!(rules(library), finding(Severity::Error));

    // Nobody looks at the note then.
    let musl = File {
        interpreter: "/lib/ld-musl-x86_64.so.1",
        needed: &["libc.musl-x86_64.so.1"],
        ..app(0b111)
    };
    assert_eq!(rules(musl), [("linux-needs-musl", Severity::Warning)]);
    // For ARM, the number stands for something else.
    let arm = File {
        machine: ARM64,
        ..app(0b111)
    };
    assert_eq!(rules(arm), []);
}

#[test]
fn misses_the_plugin_that_qt_needs_on_linux() {
    let app = || File {
        interpreter: LOADER,
        needed: &["libQt6Widgets.so.6"],
        runpath: "$ORIGIN",
        functions: &[("_ZN12QApplicationC1ERiPPci", 0)],
        ..File::default()
    };
    let qt = || File {
        soname: "libQt6Widgets.so.6",
        ..File::default()
    };
    let error = expect("app", "linux-missing-qt-plugin", Severity::Error);
    let library = "libQt6Widgets.so.6";
    assert_eq!(found(&[("app", app()), (library, qt())]), [error]);
    let plugin = ("platforms/libqxcb.so", File::default());
    assert_eq!(found(&[("app", app()), (library, qt()), plugin]), []);
}

#[test]
fn survives_damaged_files() {
    let file = File {
        interpreter: LOADER,
        soname: "a",
        needed: C_LIBRARY,
        wanted: &[("libc.so.6", "GLIBC_2.34"), ("libc.so.6", "GLIBC_2.4")],
        offers: &["A", "B"],
        functions: &[("stat", 0)],
        ..File::default()
    };
    let whole = file.build();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file");
    // Every byte once, and every length.
    for place in 0..whole.len() {
        let mut damaged = whole.clone();
        damaged[place] ^= 0xff;
        for data in [&damaged[..], &whole[..place]] {
            fs::write(&path, data).unwrap();
            let checked = check_all(&path, &Options::default());
            for (_, error) in checked.failures {
                assert!(matches!(error, Error::Malformed(_) | Error::Unsupported));
            }
        }
    }
}
