// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Compares releases that are directories, packages or single files.

mod binaries;

use std::{
    fs,
    io::{Cursor, Write},
};

use binaries::{elf, macho, pe};
use crossbin_check::{Comparison, Options, Severity, Version, compare};

type File<'a> = (&'a str, Vec<u8>);

fn compare_with(old: &[File<'_>], new: &[File<'_>], options: &Options) -> Comparison {
    let dir = tempfile::tempdir().unwrap();
    for (side, files) in [("old", old), ("new", new)] {
        for (name, data) in files {
            let path = dir.path().join(side).join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, data).unwrap();
        }
    }
    let result = compare(&dir.path().join("old"), &dir.path().join("new"), options);
    assert_eq!(result.old.failures.len() + result.new.failures.len(), 0);
    result
}

/// The file names, severities and messages of everything that got worse.
fn changes(result: &Comparison) -> Vec<(String, Severity, &str)> {
    let changes = result.changes.iter().map(|change| {
        let name = change.path.file_name().unwrap().to_str().unwrap();
        (name.to_owned(), change.severity, &*change.message)
    });
    changes.collect()
}

fn expect(
    file: &str,
    severity: Severity,
    message: &'static str,
) -> (String, Severity, &'static str) {
    (file.to_owned(), severity, message)
}

fn zip(name: &str, data: &[u8]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file(name, options).unwrap();
    zip.write_all(data).unwrap();
    zip.finish().unwrap().into_inner()
}

fn for_glibc(wanted: &[(&str, &str)]) -> Vec<u8> {
    let file = elf::File {
        interpreter: "/lib64/ld-linux-x86-64.so.2",
        needed: &["libc.so.6"],
        wanted,
        ..elf::File::default()
    };
    file.build()
}

const GLIBC_2_17: &[(&str, &str)] = &[("libc.so.6", "GLIBC_2.17")];
const GLIBC_2_28: &[(&str, &str)] = &[("libc.so.6", "GLIBC_2.28")];
const GLIBC_2_34: &[(&str, &str)] = &[("libc.so.6", "GLIBC_2.34")];
const GLIBC_2_39: &[(&str, &str)] = &[("libc.so.6", "GLIBC_2.39")];

#[test]
fn notices_a_newer_glibc_in_packages_with_other_names() {
    let old = [(
        "tool-1.0-linux.zip",
        zip("tool-1.0/tool", &for_glibc(GLIBC_2_17)),
    )];
    let new = [
        (
            "tool-1.1-linux.zip",
            zip("tool-1.1/tool", &for_glibc(GLIBC_2_34)),
        ),
        (
            "tool-1.1-win.zip",
            zip("tool-1.1/tool.exe", &pe::build(&[], (6, 0))),
        ),
    ];
    let result = compare_with(&old, &new, &Options::default());
    let message = "needs glibc 2.34, up from 2.17";
    assert_eq!(changes(&result), [expect("tool", Severity::Error, message)]);
    let change = &result.changes[0];
    assert_eq!(
        (change.rule, &*change.arch),
        (Some("linux-glibc-too-new"), "x86_64")
    );
    assert_eq!(change.new, Some(Version::new(2, 34, 0)));

    let names: Vec<_> = (result.pairs.iter())
        .map(|pair| {
            let name = |path: &Option<std::path::PathBuf>| {
                let path = path.as_ref()?;
                Some(path.file_name()?.to_str()?.to_owned())
            };
            (name(&pair.old), name(&pair.new))
        })
        .collect();
    let some = |name: &str| Some(name.to_owned());
    assert_eq!(
        names,
        [
            (some("tool-1.0-linux.zip"), some("tool-1.1-linux.zip")),
            (None, some("tool-1.1-win.zip")),
        ]
    );
    // The other way round, everything got better.
    assert_eq!(
        changes(&compare_with(&new[..1], &old, &Options::default())),
        []
    );
}

#[test]
fn accepts_what_the_options_allow() {
    let release = |wanted| [("tool", for_glibc(wanted))];
    let found = |old, new, min_glibc: Option<&str>| {
        let options = Options {
            min_glibc: min_glibc.map(|version| version.parse().unwrap()),
            ..Options::default()
        };
        let result = compare_with(&release(old), &release(new), &options);
        let changes = result.changes.iter();
        let changes = changes.map(|change| (change.severity, change.message.clone()));
        changes.collect::<Vec<_>>()
    };
    let text = |severity, message: &str| [(severity, message.to_owned())];
    assert_eq!(
        found(GLIBC_2_17, GLIBC_2_28, None),
        text(
            Severity::Info,
            "needs glibc 2.28, up from 2.17; up to 2.28 is allowed"
        )
    );
    assert_eq!(
        found(GLIBC_2_17, GLIBC_2_28, Some("2.17")),
        text(Severity::Error, "needs glibc 2.28, up from 2.17")
    );
    assert_eq!(
        found(GLIBC_2_28, GLIBC_2_34, Some("2.35")),
        text(
            Severity::Info,
            "needs glibc 2.34, up from 2.28; up to 2.35 is allowed"
        )
    );
    // It was linked statically.
    assert_eq!(
        found(&[], GLIBC_2_34, None),
        text(
            Severity::Error,
            "needs glibc 2.34, which it did not need before"
        )
    );
    assert_eq!(found(GLIBC_2_34, GLIBC_2_34, None), []);
}

#[test]
fn names_the_cpp_library_only_if_glibc_does_not_settle_it() {
    let old: &[(&str, &str)] = &[
        ("libc.so.6", "GLIBC_2.34"),
        ("libstdc++.so.6", "GLIBCXX_3.4.25"),
    ];
    let gcc_13: &[(&str, &str)] = &[
        ("libc.so.6", "GLIBC_2.34"),
        ("libstdc++.so.6", "GLIBCXX_3.4.32"),
    ];
    // Every system with this glibc has at least that GCC.
    let both: &[(&str, &str)] = &[
        ("libc.so.6", "GLIBC_2.39"),
        ("libstdc++.so.6", "GLIBCXX_3.4.32"),
    ];
    let found = |new| {
        let (old, new) = ([("tool", for_glibc(old))], [("tool", for_glibc(new))]);
        let result = compare_with(&old, &new, &Options::default());
        let messages = result.changes.iter().map(|change| change.message.clone());
        messages.collect::<Vec<_>>()
    };
    assert_eq!(
        found(gcc_13),
        ["needs the C++ library of GCC 13, up from 8"]
    );
    assert_eq!(found(both), ["needs glibc 2.39, up from 2.34"]);
}

#[test]
fn compares_each_system_and_architecture() {
    let part = |cpu, minimum| {
        let commands = [macho::min_version(minimum), macho::signature()];
        (cpu, macho::build(cpu, &commands))
    };
    let release = |intel, arm, windows| {
        [
            (
                "app",
                macho::universal(&[part(macho::X86_64, intel), part(macho::ARM64, arm)]),
            ),
            ("app.exe", pe::build(&[], windows)),
        ]
    };
    let result = compare_with(
        &release(11, 12, (6, 1)),
        &release(12, 12, (10, 0)),
        &Options::default(),
    );
    assert_eq!(
        changes(&result),
        [
            expect("app", Severity::Error, "needs macOS 12.0, up from 11.0"),
            expect(
                "app.exe",
                Severity::Info,
                "needs Windows 10.0.10240, up from 6.1; up to 10.0.17763 is allowed"
            ),
        ]
    );
    assert_eq!(result.changes[0].arch, "x86_64");

    // A new architecture is no change for anybody.
    let old = [("app", macho::universal(&[part(macho::X86_64, 11)]))];
    let new = [(
        "app",
        macho::universal(&[part(macho::X86_64, 11), part(macho::ARM64, 14)]),
    )];
    assert_eq!(changes(&compare_with(&old, &new, &Options::default())), []);
}

/// In these packages, a plugin always needed a newer system than anything else.
#[test]
fn looks_at_programs_that_something_newer_hides() {
    let shared = |soname, needed: &[&str], wanted| {
        let file = elf::File {
            soname,
            needed,
            wanted,
            ..elf::File::default()
        };
        file.build()
    };
    let release = |program, library| {
        let program = elf::File {
            interpreter: "/lib64/ld-linux-x86-64.so.2",
            needed: &["liba.so", "libc.so.6"],
            runpath: "$ORIGIN",
            wanted: program,
            ..elf::File::default()
        };
        [
            ("app/tool", program.build()),
            // These two need each other.
            (
                "app/liba.so",
                shared("liba.so", &["libb.so", "libc.so.6"], &[]),
            ),
            (
                "app/libb.so",
                shared("libb.so", &["liba.so", "libc.so.6"], library),
            ),
            (
                "app/plugin.so",
                shared("plugin.so", &["libc.so.6"], GLIBC_2_39),
            ),
        ]
    };
    let found = |old: [&'static [_]; 2], new: [&'static [_]; 2]| {
        let (old, new) = (release(old[0], old[1]), release(new[0], new[1]));
        let result = compare_with(&old, &new, &Options::default());
        let changes = result.changes.iter().map(|change| {
            let name = change.path.file_name().unwrap().to_str().unwrap();
            format!("{name} {}", change.message)
        });
        changes.collect::<Vec<_>>()
    };
    assert_eq!(
        found([GLIBC_2_17, GLIBC_2_17], [GLIBC_2_34, GLIBC_2_17]),
        ["tool needs glibc 2.34, up from 2.17"]
    );
    assert_eq!(
        found([GLIBC_2_17, GLIBC_2_17], [GLIBC_2_17, GLIBC_2_34]),
        ["tool needs glibc 2.34, up from 2.17, because of libb.so"]
    );
    // It did not start on older systems before, either.
    let nothing: [&str; 0] = [];
    assert_eq!(
        found([GLIBC_2_17, GLIBC_2_34], [GLIBC_2_34, GLIBC_2_34]),
        nothing
    );
}

#[test]
fn notices_wheels_that_promise_more_than_before() {
    let commands = [macho::min_version(14), macho::signature()];
    let wheel = zip("a.so", &macho::library(macho::ARM64, &commands));
    let name = |version| format!("a-1.0-cp312-cp312-macosx_{version}_0_arm64.whl");
    let (honest, wrong) = (name(14), name(11));
    let message = "requires macOS 14.0, but the name of the package promises 11.0";
    let found = |old: &str, new: &str| {
        let (old, new) = ([(old, wheel.clone())], [(new, wheel.clone())]);
        let result = compare_with(&old, &new, &Options::default());
        let changes = result.changes.into_iter();
        changes
            .map(|change| (change.severity, change.message))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        found(&honest, &wrong),
        [(Severity::Warning, message.to_owned())]
    );
    assert_eq!(found(&wrong, &wrong), []);
}

#[test]
fn follows_the_libraries_of_windows_and_macos() {
    let mac = |library, optional| {
        let load = if optional {
            macho::LOAD_WEAK_DYLIB
        } else {
            macho::LOAD_DYLIB
        };
        let program = [
            macho::min_version(11),
            macho::path(load, "@executable_path/liba.dylib"),
            macho::signature(),
        ];
        let own = |name, minimum| {
            let id = macho::path(macho::ID_DYLIB, name);
            let commands = [id, macho::min_version(minimum), macho::signature()];
            macho::library(macho::ARM64, &commands)
        };
        [
            ("app/tool", macho::build(macho::ARM64, &program)),
            ("app/liba.dylib", own("@rpath/liba.dylib", library)),
            ("app/plugin.dylib", own("@rpath/plugin.dylib", 15)),
        ]
    };
    let options = Options::default();
    let because = "needs macOS 14.0, up from 12.0, because of liba.dylib";
    assert_eq!(
        changes(&compare_with(&mac(12, false), &mac(14, false), &options)),
        [expect("tool", Severity::Error, because)]
    );
    // It also starts without the library.
    assert_eq!(
        changes(&compare_with(&mac(12, true), &mac(14, true), &options)),
        []
    );

    let windows = |function| {
        let import = |dll, function| pe::build(&[(dll, &[function])], (6, 0));
        let as_dll = |mut file: Vec<u8>| {
            file[0x57] = 0x20;
            file
        };
        [
            ("app/tool.exe", import("a.dll", "run")),
            (
                "app/a.dll",
                as_dll(pe::export(import("kernel32.dll", function), &["run"])),
            ),
            (
                "app/plugin.dll",
                as_dll(import("kernel32.dll", "IsWow64Process2")),
            ),
        ]
    };
    let options = Options {
        min_windows: "6.1".parse().unwrap(),
        ..Options::default()
    };
    let result = compare_with(
        &windows("GetTickCount64"),
        &windows("GetSystemTimePreciseAsFileTime"),
        &options,
    );
    let found = changes(&result);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!((&*found[0].0, found[0].1), ("tool.exe", Severity::Error));
    assert!(found[0].2.ends_with(", because of a.dll"), "{found:?}");
}

#[test]
fn reports_only_problems_that_the_old_release_did_not_have() {
    let release = |files: &[(&'static str, &[&str])]| {
        let files = files.iter().map(|(name, dlls)| {
            let dlls: Vec<(&str, &[&str])> = dlls.iter().map(|dll| (*dll, &[][..])).collect();
            (*name, pe::build(&dlls, (6, 0)))
        });
        files.collect::<Vec<_>>()
    };
    let found = |old: &[(&'static str, &[&str])], new: &[(&'static str, &[&str])]| {
        let result = compare_with(&release(old), &release(new), &Options::default());
        let changes = result.changes.iter().map(|change| {
            assert_eq!((change.old, change.new), (None, None));
            let name = change.path.file_name().unwrap().to_str().unwrap();
            let what = change.message.split(':').next().unwrap();
            format!(
                "{} {name} {what} ({})",
                change.severity,
                change.rule.unwrap()
            )
        });
        changes.collect::<Vec<_>>()
    };
    let nothing: [&str; 0] = [];
    let good: &[(&str, &[&str])] = &[("app/a.exe", &["kernel32.dll"])];
    let runtime: &[(&str, &[&str])] = &[("app/a.exe", &["vcruntime140.dll"])];
    let unknown: &[(&str, &[&str])] = &[("app/a.exe", &["kernel32.dll", "foo-1.dll"])];
    assert_eq!(
        found(good, runtime),
        ["error a.exe needs vcruntime140.dll (win-vc-runtime)"]
    );
    assert_eq!(
        found(good, unknown),
        ["warning a.exe needs foo-1.dll (win-unknown-dll)"]
    );
    assert_eq!(found(runtime, good), nothing);
    // Whoever has installed the runtime has all of these files.
    let more: &[(&str, &[&str])] = &[
        ("app/a.exe", &["vcruntime140.dll", "msvcp140.dll"]),
        ("app/b.exe", &["vcruntime140_1.dll"]),
    ];
    assert_eq!(found(runtime, more), nothing);
    // Another version of the library, in a file with another name.
    let renamed: &[(&str, &[&str])] = &[("app/b.exe", &["foo-2.dll"])];
    assert_eq!(found(unknown, renamed), nothing);
}

/// The name of a wheel can promise more than the options ask for.
#[test]
fn notices_broken_promises_although_the_version_is_allowed() {
    let wheel = |tag: &str, wanted| {
        let module = elf::File {
            soname: "a.so",
            needed: &["libc.so.6"],
            wanted,
            ..elf::File::default()
        };
        let name = format!("a-1.0-cp312-cp312-{tag}_x86_64.whl");
        (name, zip("a/a.so", &module.build()))
    };
    let found = |old: (String, Vec<u8>), new: (String, Vec<u8>)| {
        let old = [(&*old.0, old.1)];
        let new = [(&*new.0, new.1)];
        let result = compare_with(&old, &new, &Options::default());
        let changes = result.changes.iter();
        let changes = changes.map(|change| (change.severity, change.message.clone()));
        changes.collect::<Vec<_>>()
    };
    let changes = found(
        wheel("manylinux_2_17", GLIBC_2_17),
        wheel("manylinux_2_17", GLIBC_2_28),
    );
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert_eq!(changes[0].0, Severity::Error);
    assert!(changes[0].1.contains("2.17"), "{changes:?}");
    assert_eq!(changes[1].0, Severity::Info);

    let honest = found(
        wheel("manylinux_2_17", GLIBC_2_17),
        wheel("manylinux_2_28", GLIBC_2_28),
    );
    assert_eq!(honest.len(), 1, "{honest:?}");
    // The error about the version itself is enough.
    let much = found(
        wheel("manylinux_2_17", GLIBC_2_17),
        wheel("manylinux_2_17", GLIBC_2_34),
    );
    assert_eq!(
        much,
        [(Severity::Error, "needs glibc 2.34, up from 2.17".to_owned())]
    );
}

#[test]
fn notices_systems_that_are_gone() {
    let mac = |cpus: &[u32]| {
        let slices = cpus.iter().map(|cpu| {
            let commands = [macho::min_version(11), macho::signature()];
            (*cpu, macho::build(*cpu, &commands))
        });
        macho::universal(&slices.collect::<Vec<_>>())
    };
    let windows = || pe::build(&[], (6, 0));
    let linux = |machine| {
        let file = elf::File {
            machine,
            interpreter: "/lib/ld.so",
            needed: &["libc.so.6"],
            wanted: GLIBC_2_17,
            ..elf::File::default()
        };
        file.build()
    };
    let found = |old: &[File<'_>], new: &[File<'_>]| {
        let result = compare_with(old, new, &Options::default());
        let changes = result.changes.iter().map(|change| {
            assert_eq!(change.rule, None);
            format!("{}: {}", change.severity, change.message)
        });
        changes.collect::<Vec<_>>()
    };
    let nothing: [&str; 0] = [];

    let both = [("app/tool", mac(&[macho::X86_64, macho::ARM64]))];
    let intel = [("app/tool", mac(&[macho::X86_64, macho::X86_64]))];
    let arm = [("app/tool", mac(&[macho::ARM64, macho::ARM64]))];
    let no_intel = "error: has no program for macOS on x86_64 any more";
    assert_eq!(found(&both, &arm), [no_intel]);
    // These computers can run the other one.
    let no_arm = "warning: has no program for macOS on arm64 any more";
    assert_eq!(found(&both, &intel), [no_arm]);
    assert_eq!(found(&intel, &both), nothing);
    let mut old_windows = windows();
    old_windows[0x44..0x46].copy_from_slice(&0x14c_u16.to_le_bytes());
    let old_windows = [("app/tool.exe", old_windows)];
    let new_windows = [("app/tool.exe", windows())];
    assert_eq!(
        found(&old_windows, &new_windows),
        ["error: has no program for Windows on i386 any more"]
    );
    assert_eq!(
        found(&new_windows, &old_windows),
        ["warning: has no program for Windows on x86_64 any more"]
    );

    let for_linux = |machine| [("app/tool", linux(machine))];
    assert_eq!(
        found(&for_linux(elf::X86_64), &for_linux(elf::ARM64)),
        ["error: has no program for Linux on x86_64 any more"]
    );
    // Not everybody needs all of the programs.
    let mixed = [
        ("app/tool", linux(elf::X86_64)),
        ("app/tool.exe", windows()),
    ];
    assert_eq!(
        found(&mixed, &mixed[..1]),
        ["warning: has no program for Windows on x86_64 any more"]
    );
    let helper = [
        ("app/tool.exe", windows()),
        ("app/helper.exe", pe::for_arm(windows())),
    ];
    assert_eq!(
        found(&helper, &helper[..1]),
        ["warning: has no program for Windows on arm64 any more"]
    );
    // Libraries only count if there are no programs.
    let plugin = [
        ("app/tool.exe", windows()),
        ("app/plugin.dll", pe::for_arm(pe::library(&[]))),
    ];
    assert_eq!(found(&plugin, &plugin[..1]), nothing);
    assert_eq!(
        found(&plugin[1..], &[("app/plugin.dll", pe::library(&[]))]),
        ["error: has no library for Windows on arm64 any more"]
    );
}

#[test]
fn finds_a_system_in_another_new_package() {
    let mac = |cpus: &[u32]| {
        let slices = cpus.iter().map(|cpu| {
            let commands = [macho::min_version(11), macho::signature()];
            (*cpu, macho::build(*cpu, &commands))
        });
        zip("tool", &macho::universal(&slices.collect::<Vec<_>>()))
    };
    let old = [("tool-1.0-macos.zip", mac(&[macho::X86_64, macho::ARM64]))];
    let new = [
        ("tool-1.1-macos.zip", mac(&[macho::ARM64, macho::ARM64])),
        (
            "tool-1.1-old-macs.zip",
            mac(&[macho::X86_64, macho::X86_64]),
        ),
    ];
    let options = Options::default();
    let lost = "has no program for macOS on x86_64 any more";
    let expected = |severity| [expect("tool-1.1-macos.zip", severity, lost)];
    assert_eq!(
        changes(&compare_with(&old, &new, &options)),
        expected(Severity::Warning)
    );
    assert_eq!(
        changes(&compare_with(&old, &new[..1], &options)),
        expected(Severity::Error)
    );
}
