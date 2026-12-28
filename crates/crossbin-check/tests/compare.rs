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
        ("linux-glibc-too-new", "x86_64")
    );
    assert_eq!(change.new, Version::new(2, 34, 0));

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
