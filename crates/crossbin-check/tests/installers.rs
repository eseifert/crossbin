// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Checks archives of 7-Zip.

mod binaries;
#[path = "binaries/sevenz.rs"]
mod sevenz;

use std::{fs, io::Write};

use binaries::{elf, pe};
use crossbin_check::{Checked, Options, check_all};
use lzma_rust2::{Lzma2Options, Lzma2Writer};
use sevenz::{Method, STORED, sevenz};

const RUNTIME: &str = "VCRUNTIME140.dll";

fn program() -> Vec<u8> {
    pe::build(&[(RUNTIME, &[])], (6, 0))
}

fn check(name: &str, data: &[u8]) -> Checked {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    fs::write(&path, data).unwrap();
    let mut checked = check_all(&path, &Options::default());
    for report in &mut checked.reports {
        report.path = report.path.strip_prefix(&path).unwrap().to_owned();
    }
    checked
}

/// The files that miss the Visual C++ runtime, sorted.
fn missing(checked: &Checked) -> Vec<&str> {
    assert!(checked.failures.is_empty(), "{:?}", checked.failures);
    let bad = checked.reports.iter().filter(|report| {
        let mut findings = report.findings.iter();
        findings.any(|finding| finding.rule == "win-vc-runtime")
    });
    let mut bad: Vec<&str> = bad.map(|report| report.path.to_str().unwrap()).collect();
    bad.sort();
    bad
}

fn lzma2(data: &[u8]) -> Vec<u8> {
    let mut writer = Lzma2Writer::new(Vec::new(), Lzma2Options::default());
    writer.write_all(data).unwrap();
    writer.finish().unwrap()
}

const LZMA2: Method<'_> = Method {
    id: &[0x21],
    options: &[24],
    pack: lzma2,
};

#[test]
fn opens_archives_of_7_zip() {
    let (program, library) = (program(), pe::library(&[RUNTIME]));
    let files = [
        ("bin", None, 0),
        ("bin/app.exe", Some(&program[..]), 0),
        ("bin/long.txt", Some(&[7; 40_000]), 0),
        ("bin/Bücher/plugin.dll", Some(&library), 0),
    ];
    for method in [STORED, LZMA2] {
        let data = sevenz(&method, &files);
        let checked = check("a.7z", &data);
        assert_eq!(missing(&checked), ["bin/Bücher/plugin.dll", "bin/app.exe"]);
        assert!(checked.unopened.is_empty());
        let outer = [("inner/A.7Z", Some(&data[..]), 0)];
        assert_eq!(missing(&check("a.7z", &sevenz(&STORED, &outer))).len(), 2);
    }
}

#[test]
fn reads_the_permissions_of_7_zip() {
    let program = elf::File {
        interpreter: "/lib64/ld-linux-x86-64.so.2",
        needed: &["libc.so.6"],
        ..elf::File::default()
    };
    let program = program.build();
    let rules = |mode| {
        let checked = check("a.7z", &sevenz(&STORED, &[("app", Some(&program), mode)]));
        let findings = checked.reports[0].findings.iter();
        findings.map(|finding| finding.rule).collect::<Vec<_>>()
    };
    assert_eq!(rules(0o100_755), [""; 0]);
    assert_eq!(rules(0o100_644), ["linux-not-executable"]);
}

#[test]
fn says_if_7_zip_packs_in_another_way() {
    let program = program();
    let files = [("app.exe", Some(&program[..]), 0)];
    // AES, which needs a password.
    let secret = Method {
        id: &[6, 0xf1, 7, 1],
        ..STORED
    };
    let data = sevenz(&secret, &files);
    let checked = check("a.7z", &data);
    assert_eq!((checked.reports.len(), checked.unopened.len()), (0, 1));
    let data = sevenz(&STORED, &files);
    for (data, text) in [
        (&data[..100], "ends too early"),
        (&program[..], "no archive of 7-Zip"),
    ] {
        let checked = check("a.7z", data);
        let (_, error) = &checked.failures[0];
        assert!(error.to_string().contains(text), "{error}");
    }
}

#[test]
fn survives_damaged_archives_of_7_zip() {
    let data = sevenz(
        &LZMA2,
        &[("a.exe", Some(&[1; 99]), 0), ("b", Some(b"b"), 0)],
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.7z");
    for at in 6..data.len() {
        for value in [0, 1, 0x7f, 0xff] {
            let mut data = data.clone();
            data[at] = value;
            fs::write(&path, data).unwrap();
            check_all(&path, &Options::default());
        }
    }
}
