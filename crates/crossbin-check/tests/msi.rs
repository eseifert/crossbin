// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Checks installers for Windows.

mod binaries;
#[path = "binaries/msi.rs"]
mod msi;

use std::{fs, io::Write, path::PathBuf};

use binaries::pe;
use crossbin_check::{Checked, Gap, Options, Role, check_all};
use msi::{Method, Msi};

const RUNTIME: &str = "VCRUNTIME140.dll";
const DIRECTORIES: &[(&str, &str, &str)] = &[
    ("TARGETDIR", "", "SourceDir"),
    ("ProgramFiles64Folder", "TARGETDIR", "."),
    ("APP", "ProgramFiles64Folder", "abcdefgh|The App:src"),
    ("PLUGINS", "APP", "plugins"),
    ("System64Folder.1234", "TARGETDIR", "System64"),
];
const PLAIN: Msi<'_> = Msi {
    directories: DIRECTORIES,
    files: &[],
    condition: ("VersionNT >= 603", "Needs Windows 8.1"),
    cabinet: "#cab1.cab",
    method: Method::Stored,
};

fn program() -> Vec<u8> {
    pe::build(&[(RUNTIME, &[])], (6, 0))
}

fn check(name: &str, data: &[u8]) -> Checked {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    fs::write(&path, data).unwrap();
    let mut checked = check_all(&path, &Options::default());
    for report in &mut checked.reports {
        report.path = report.path.strip_prefix(dir.path()).unwrap().to_owned();
    }
    checked
}

/// The files that miss the Visual C++ runtime.
fn missing(checked: &Checked) -> Vec<PathBuf> {
    let bad = |report: &&crossbin_check::Report| {
        let mut findings = report.findings.iter();
        findings.any(|finding| finding.rule == "win-vc-runtime")
    };
    let bad = checked.reports.iter().filter(bad);
    bad.map(|report| report.path.clone()).collect()
}

#[test]
fn opens_installers() {
    // Longer than a block, so that the program is in two of them.
    let long = vec![7; 40_000];
    let files = [
        ("APP", "empty.txt", Vec::new()),
        ("APP", "xyz.dat|data.txt", long),
        ("APP", "app.exe", program()),
        ("PLUGINS", "same.exe", program()),
        (
            "PLUGINS",
            "PLUGIN~1.DLL|plugin.dll",
            pe::library(&[RUNTIME]),
        ),
    ];
    let names = [
        "The App/app.exe",
        "The App/plugins/plugin.dll",
        "The App/plugins/same.exe",
    ];
    for method in [Method::Stored, Method::Zip, Method::Lzx] {
        let msi = Msi {
            files: &files,
            method,
            ..PLAIN
        };
        let data = msi.build();
        let checked = check("a.msi", &data);
        assert!(
            checked.failures.is_empty(),
            "{method:?} {:?}",
            checked.failures
        );
        assert!(checked.unopened.is_empty());
        let mut found = missing(&checked);
        found.sort();
        assert_eq!(found, names.map(|name| PathBuf::from("a.msi").join(name)));

        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("setup/A.MSI", options).unwrap();
        zip.write_all(&data).unwrap();
        let zip = zip.finish().unwrap().into_inner();
        assert_eq!(missing(&check("a.zip", &zip)).len(), 3);
    }
}

#[test]
fn finds_what_an_installer_brings() {
    let count = |dir: &'static str| {
        let files = [
            ("APP", "app.exe", program()),
            ("PLUGINS", "plugin.dll", pe::library(&[RUNTIME])),
            (dir, RUNTIME, pe::library(&[])),
        ];
        let checked = check(
            "a.msi",
            &Msi {
                files: &files,
                ..PLAIN
            }
            .build(),
        );
        assert_eq!(checked.reports.len(), 3);
        (missing(&checked).len(), checked.reports[2].role.clone())
    };
    assert_eq!(count("APP").0, 0);
    // Every program finds it there.
    let (missing, role) = count("System64Folder.1234");
    assert_eq!(missing, 0);
    assert!(matches!(role, Role::Linked { .. }));
    assert_eq!(count("PLUGINS").0, 1);
}

#[test]
fn does_not_judge_what_an_installer_asks_for() {
    let check = |condition, name| {
        let files = [("APP", "app.exe", program()), ("APP", name, Vec::new())];
        let checked = check(
            "a.msi",
            &Msi {
                files: &files,
                condition,
                ..PLAIN
            }
            .build(),
        );
        let gaps = &checked.reports[0].not_checked;
        (
            missing(&checked).len(),
            gaps.contains(&Gap::InstallerRuntime),
        )
    };
    let asks = (
        "Installed OR FOUND",
        "Please install the Visual C++ Redistributable first",
    );
    assert_eq!(check(asks, "a.txt"), (0, true));
    // Nobody starts it.
    assert_eq!(check(PLAIN.condition, "vc_redist.x64.exe"), (1, false));
}

#[test]
fn says_if_files_are_not_in_the_installer() {
    let files = [("APP", "app.exe", program())];
    let checked = check(
        "a.msi",
        &Msi {
            files: &files,
            cabinet: "cab1.cab",
            ..PLAIN
        }
        .build(),
    );
    assert_eq!((checked.reports.len(), checked.unopened.len()), (0, 1));
    let checked = check("a.msi", b"something else");
    assert_eq!((checked.reports.len(), checked.unopened.len()), (0, 1));
}

#[test]
fn survives_damaged_installers() {
    let files = [
        ("APP", "app.exe", program()),
        ("PLUGINS", "plugin.dll", pe::library(&[RUNTIME])),
    ];
    for method in [Method::Zip, Method::Lzx] {
        let good = Msi {
            files: &files,
            method,
            ..PLAIN
        }
        .build();
        for at in (0..good.len()).step_by(13) {
            let mut data = good.clone();
            data[at] ^= [0xff, 1, 0x80][at % 3];
            check("a.msi", &data);
            if at % 10 == 0 {
                check("a.msi", &good[..at]);
            }
        }
    }
    // Directories inside of each other, in a circle.
    let directories = [("APP", "PLUGINS", "a"), ("PLUGINS", "APP", "b")];
    let msi = Msi {
        directories: &directories,
        files: &files,
        ..PLAIN
    };
    assert_eq!(check("a.msi", &msi.build()).reports.len(), 2);
}
