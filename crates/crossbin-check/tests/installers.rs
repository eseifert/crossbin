// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Checks archives of 7-Zip, and programs for Windows that unpack themselves.

mod binaries;
#[path = "binaries/nsis.rs"]
mod nsis;
#[path = "binaries/sevenz.rs"]
mod sevenz;

use std::{fs, io::Write};

use binaries::{elf, pe};
use crossbin_check::{Checked, Error, Gap, Options, Role, Severity, check_all};
use lzma_rust2::{Lzma2Options, Lzma2Writer};
use nsis::{Command, Packing, Version, nsis};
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

fn is_closed(checked: &Checked) -> bool {
    checked.reports[0].not_checked.contains(&Gap::PackedFiles)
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
    // The report about the program says it.
    let checked = check("setup.exe", &[program.clone(), data].concat());
    assert!(is_closed(&checked) && checked.unopened.is_empty());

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

#[test]
fn opens_programs_that_unpack_themselves() {
    let inner = program();
    let data = sevenz(&LZMA2, &[("app.exe", Some(&inner), 0)]);
    let settings = b";!@Install@!UTF-8!\nTitle=\"x\"\n;!@InstallEnd@!\n";
    for settings in [&[][..], settings] {
        let file = [&pe::build(&[], (6, 0)), settings, &data].concat();
        let checked = check("setup.exe", &file);
        assert_eq!(missing(&checked), ["app.exe"]);
        assert!(!is_closed(&checked));
    }
}

/// An installer with two programs and a plugin, each in its own directory.
fn commands(runtime: &str) -> Vec<Command<'_>> {
    vec![
        Command::Extract(r"$PLUGINSDIR\System.dll", pe::library(&[])),
        Command::SetDirectory("$INSTDIR"),
        Command::Extract("app.exe", program()),
        Command::KeepDirectory("$OUTDIR"),
        Command::SetDirectory(r"$_OUTDIR\plugins"),
        Command::Extract("plugin.dll", pe::library(&[RUNTIME])),
        Command::SetDirectory(r"$_OUTDIR"),
        Command::Extract("tool.exe", program()),
        Command::Extract(runtime, pe::library(&[])),
    ]
}

#[test]
fn opens_installers_of_nsis() {
    let versions = [
        Version::Two,
        Version::Three,
        Version::ThreeUnicode,
        Version::Park,
        Version::Large,
    ];
    let packings = [
        Packing::None,
        Packing::Deflate,
        Packing::Lzma,
        Packing::WholeDeflate,
        Packing::WholeLzma,
    ];
    let build = |version, packing, commands: &[_], text| {
        nsis(pe::build(&[], (4, 0)), version, packing, commands, text)
    };
    for (version, packing) in versions.into_iter().flat_map(|v| packings.map(|p| (v, p))) {
        let found = |runtime| {
            let installer = build(version, packing, &commands(runtime), "");
            let checked = check("setup.exe", &installer);
            assert!(!is_closed(&checked));
            assert_eq!(checked.reports.len(), 6);
            missing(&checked).join(" ")
        };
        assert_eq!(found("other.dll"), "app.exe plugins/plugin.dll tool.exe");
        assert_eq!(found(RUNTIME), "");
        assert_eq!(found(r"$SYSDIR\VCRUNTIME140.dll"), "");
    }

    let text = "Downloading vc_redist.x64.exe";
    let asks = build(
        Version::ThreeUnicode,
        Packing::Lzma,
        &commands("a.dll"),
        text,
    );
    let checked = check("setup.exe", &asks);
    assert_eq!(missing(&checked), [""; 0]);
    let gaps = checked.reports.iter().map(|report| &report.not_checked);
    let asks = gaps.filter(|gaps| gaps.contains(&Gap::InstallerRuntime));
    assert_eq!(asks.count(), 3);
}

#[test]
fn checks_archives_in_installers_of_nsis() {
    // electron-builder does this.
    let inner = program();
    let archive = sevenz(&LZMA2, &[("App.exe", Some(&inner), 0)]);
    let commands = [Command::Extract(r"$PLUGINSDIR\app-64.7z", archive)];
    let program = pe::build(&[], (4, 0));
    let installer = nsis(
        program,
        Version::ThreeUnicode,
        Packing::Deflate,
        &commands,
        "",
    );
    let checked = check("setup.exe", &installer);
    assert_eq!(missing(&checked), ["$PLUGINSDIR/app-64.7z/App.exe"]);
    assert_eq!(checked.reports[1].role, Role::Program);
}

#[test]
fn says_if_an_installer_is_damaged_or_unknown() {
    let build = |packing| {
        let program = pe::build(&[], (4, 0));
        nsis(program, Version::Three, packing, &commands("a.dll"), "")
    };
    for packing in [Packing::Deflate, Packing::WholeLzma] {
        let file = build(packing);
        let checked = check("setup.exe", &file[..file.len() - 9]);
        let (_, error) = &checked.failures[0];
        assert!(matches!(error, Error::Malformed(text) if text == "it ends too early"));
        // A signature can follow.
        let signed = [&file[..], &[1; 99]].concat();
        assert_eq!(missing(&check("setup.exe", &signed)).len(), 3);
    }
    // The size of the script does not fit.
    let mut file = build(Packing::None);
    let magic = b"NullsoftInst";
    let at = file.windows(12).position(|part| part == magic).unwrap();
    file[at + 12] ^= 1;
    let checked = check("setup.exe", &file);
    assert!(is_closed(&checked) && checked.failures.is_empty());
    assert!(
        checked.reports[0]
            .findings
            .iter()
            .all(|f| f.severity > Severity::Error)
    );
}

#[test]
fn survives_damaged_installers() {
    let commands = [
        Command::SetDirectory(r"$INSTDIR\a"),
        Command::Extract("b.dll", vec![1; 9]),
        Command::Extract(r"$SYSDIR\c.dll", vec![2; 9]),
    ];
    let program = pe::build(&[], (4, 0));
    let start = program.len();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("setup.exe");
    for version in [Version::Three, Version::ThreeUnicode] {
        let data = nsis(program.clone(), version, Packing::None, &commands, "");
        for at in start..data.len() {
            for value in [0, 0x7f, 0xff] {
                let mut data = data.clone();
                data[at] = value;
                fs::write(&path, data).unwrap();
                check_all(&path, &Options::default());
            }
        }
    }
}
