// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Checks disk images of macOS.

mod binaries;
#[path = "binaries/dmg.rs"]
mod dmg;

use std::{fs, path::Path};

use binaries::macho::{self, X86_64};
use crossbin_check::{Checked, Options, check_all};
use dmg::{File, LINK, Method, PROGRAM};

fn check(data: &[u8]) -> Checked {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.dmg");
    fs::write(&path, data).unwrap();
    let mut checked = check_all(&path, &Options::default());
    for report in &mut checked.reports {
        report.path = report.path.strip_prefix(&path).unwrap().to_owned();
    }
    checked
}

/// The files, and the rules that they break.
fn found(data: &[u8]) -> Vec<(String, Vec<&'static str>)> {
    let checked = check(data);
    assert!(checked.failures.is_empty(), "{:?}", checked.failures);
    assert!(checked.unopened.is_empty(), "{:?}", checked.unopened);
    let mut found: Vec<_> = (checked.reports.iter())
        .map(|report| {
            let findings = report.findings.iter().map(|finding| finding.rule);
            let findings = findings.filter(|rule| *rule != "mac-min-version");
            let path = report.path.to_str().unwrap().replace('\\', "/");
            (path, findings.collect())
        })
        .collect();
    found.sort();
    found
}

/// Longer than a block of the disk, so that it is in several pieces.
fn program(commands: &[Vec<u8>]) -> Vec<u8> {
    let commands = [&[macho::versions(11, 14)], commands].concat();
    let mut file = macho::build(X86_64, &commands);
    file.extend((0..20_000_u32).flat_map(u32::to_le_bytes));
    file
}

#[test]
fn opens_disk_images() {
    let main = program(&[macho::path(
        macho::LOAD_DYLIB,
        "@executable_path/../Frameworks/a.dylib",
    )]);
    let library = macho::library(X86_64, &[macho::versions(11, 14)]);
    let files: &[File<'_>] = &[
        ("A.app/Contents/MacOS/a", PROGRAM, &main),
        ("A.app/Contents/Info.plist", 0o100_644, b"<plist/>"),
        ("A.app/Contents/Frameworks/b.dylib", 0o100_644, &library),
        ("Applications", LINK, b"/Applications"),
        ("Notes", 0o100_644, b""),
    ];
    let names = |library| {
        let main = ("A.app/Contents/MacOS/a".to_owned(), library);
        [
            ("A.app/Contents/Frameworks/b.dylib".to_owned(), vec![]),
            main,
        ]
    };
    let missing = names(vec!["mac-missing-dylib"]);
    // A link takes the place of the library, or of its directory.
    let link: File<'_> = ("A.app/Contents/Frameworks/a.dylib", LINK, b"b.dylib");
    let elsewhere = program(&[macho::path(
        macho::LOAD_DYLIB,
        "@executable_path/lib/b.dylib",
    )]);
    let to_directory: File<'_> = ("A.app/Contents/MacOS/lib", LINK, b"../Frameworks");
    let main: File<'_> = ("A.app/Contents/MacOS/a", PROGRAM, &elsewhere);
    let with_links = [
        [files, &[link]].concat(),
        [&[main, to_directory], &files[1..]].concat(),
    ];
    for system in [dmg::hfs, dmg::apfs] {
        let disk = system(files);
        for method in [
            Method::Bzip2,
            Method::Lzfse,
            Method::Plain,
            Method::Xz,
            Method::Zlib,
        ] {
            assert_eq!(found(&dmg::build(&disk, method, 8)), missing, "{method:?}");
        }
        for files in &with_links {
            let image = dmg::build(&system(files), Method::Zlib, 1000);
            assert_eq!(found(&image), names(vec![]));
        }
    }
}

#[test]
fn reads_permissions_in_disk_images() {
    let main = program(&[]);
    let rules = |mode| {
        let files: &[File<'_>] = &[("a", mode, &main)];
        [dmg::hfs(files), dmg::apfs(files)].map(|disk| {
            let mut found = found(&dmg::build(&disk, Method::Zlib, 8));
            found.pop().unwrap().1
        })
    };
    let fine = Vec::<&str>::new;
    let lost = || vec!["mac-not-executable"];
    assert_eq!(rules(PROGRAM), [fine(), fine()]);
    assert_eq!(rules(0o100_644), [lost(), lost()]);
    // Some tools for the older file system do not write any.
    assert_eq!(rules(0), [fine(), lost()]);
}

#[test]
fn says_if_a_disk_image_cannot_be_opened() {
    let main = program(&[]);
    let disk = dmg::hfs(&[("a", PROGRAM, &main)]);
    let mut encrypted = dmg::apfs(&[("a", PROGRAM, &main)]);
    encrypted[4 * 4096 + 264] = 0;
    let unknown = [
        dmg::build(&encrypted, Method::Zlib, 8),
        dmg::build(&disk, Method::Unknown, 8),
        // Another file system, and no image at all.
        dmg::build(&[1; 4096], Method::Zlib, 8),
        b"encrypted".repeat(100),
    ];
    for data in unknown {
        let checked = check(&data);
        assert!(checked.failures.is_empty(), "{:?}", checked.failures);
        assert_eq!(checked.unopened.len(), 1);
        assert!(checked.unopened[0].ends_with(Path::new("a.dmg")));
        assert!(checked.reports.is_empty());
    }
}

/// With one byte that is different.
fn damage(data: &[u8], at: usize) -> Vec<u8> {
    let mut data = data.to_vec();
    data[at] ^= [0xff, 1, 0x80, 0x41][at % 4];
    data
}

fn two_files(system: fn(&[File<'_>]) -> Vec<u8>) -> Vec<u8> {
    let library = macho::library(X86_64, &[macho::versions(11, 14)]);
    system(&[
        ("A.app/a", PROGRAM, &library),
        ("A.app/b", 0o100_644, &library),
    ])
}

fn check_damaged(disk: &[u8]) {
    // Most of it is empty.
    let places = (0..disk.len()).filter(|at| disk[*at] != 0 || at % 61 == 0);
    for at in places {
        check(&dmg::build(&damage(disk, at), Method::Plain, 64));
    }
}

#[test]
fn survives_damaged_disks_with_hfs() {
    check_damaged(&two_files(dmg::hfs));
}

#[test]
fn survives_damaged_disks_with_apfs() {
    check_damaged(&two_files(dmg::apfs));
}

#[test]
fn survives_damaged_disk_images() {
    let image = dmg::build(&two_files(dmg::hfs), Method::Zlib, 8);
    for at in (0..image.len()).step_by(3) {
        check(&damage(&image, at));
    }
    for length in (0..image.len()).step_by(31) {
        check(&image[..length]);
    }
}
