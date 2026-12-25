// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Checks hand-built binaries that contain just the headers under test.

use std::{fs, path::Path};

use crossbin_check::{Error, Finding, Options, Report, Severity, check};

fn options(min_windows: &str, min_macos: Option<&str>) -> Options {
    Options {
        min_windows: min_windows.parse().unwrap(),
        min_macos: min_macos.map(|v| v.parse().unwrap()),
    }
}

/// Writes `binary` next to `neighbours` and checks it.
fn check_with(binary: &[u8], neighbours: &[&str], options: &Options) -> Report {
    let dir = tempfile::tempdir().unwrap();
    for name in neighbours {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
    }
    let path = dir.path().join("program");
    fs::write(&path, binary).unwrap();
    check(&path, options).unwrap()
}

fn rules(report: &Report) -> Vec<(&'static str, Severity)> {
    let rule = |f: &Finding| (f.rule, f.severity);
    report.findings.iter().map(rule).collect()
}

mod pe {
    /// A 64-bit Windows program with one section that holds its import table.
    pub fn build(imports: &[(&str, &[&str])], subsystem: (u16, u16)) -> Vec<u8> {
        const RVA: u32 = 0x1000;
        // Descriptors first, then per DLL: its name, the thunks, the function names.
        let mut section = vec![0; 20 * (imports.len() + 1)];
        for (index, (dll, functions)) in imports.iter().enumerate() {
            let name = RVA + section.len() as u32;
            section.extend(dll.bytes().chain([0]));
            section.resize(section.len().next_multiple_of(8), 0);
            let thunks = section.len();
            section.resize(thunks + 8 * (functions.len() + 1), 0);
            for (slot, function) in functions.iter().enumerate() {
                let address = u64::from(RVA) + section.len() as u64;
                section[thunks + 8 * slot..][..8].copy_from_slice(&address.to_le_bytes());
                section.extend([0, 0]);
                section.extend(function.bytes().chain([0]));
            }
            let thunks = RVA + thunks as u32;
            let descriptor = &mut section[20 * index..][..20];
            descriptor[0..4].copy_from_slice(&thunks.to_le_bytes());
            descriptor[12..16].copy_from_slice(&name.to_le_bytes());
            descriptor[16..20].copy_from_slice(&thunks.to_le_bytes());
        }

        let mut file = vec![0; 0x400];
        let mut put = |at: usize, bytes: &[u8]| file[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, b"MZ");
        put(0x3c, &0x40u32.to_le_bytes());
        put(0x40, b"PE\0\0");
        put(0x44, &0x8664u16.to_le_bytes()); // machine
        put(0x46, &1u16.to_le_bytes()); // sections
        put(0x54, &240u16.to_le_bytes()); // size of the optional header
        put(0x56, &0x22u16.to_le_bytes()); // executable, large addresses
        let optional = 0x58;
        put(optional, &0x20bu16.to_le_bytes());
        put(optional + 32, &0x1000u32.to_le_bytes()); // section alignment
        put(optional + 36, &0x200u32.to_le_bytes()); // file alignment
        put(optional + 48, &subsystem.0.to_le_bytes());
        put(optional + 50, &subsystem.1.to_le_bytes());
        put(optional + 108, &16u32.to_le_bytes()); // data directories
        put(optional + 120, &RVA.to_le_bytes()); // import table
        put(optional + 124, &(section.len() as u32).to_le_bytes());
        let header = optional + 240;
        put(header, b".idata");
        put(header + 8, &(section.len() as u32).to_le_bytes());
        put(header + 12, &RVA.to_le_bytes());
        put(header + 16, &(section.len() as u32).to_le_bytes());
        put(header + 20, &0x400u32.to_le_bytes());
        file.extend(section);
        file
    }
}

mod macho {
    pub const X86_64: u32 = 0x0100_0007;
    pub const ARM64: u32 = 0x0100_000c;
    pub const LOAD_DYLIB: u32 = 0xc;
    pub const LOAD_WEAK_DYLIB: u32 = 0x8000_0018;
    pub const RPATH: u32 = 0x8000_001c;

    fn command(id: u32, body: &[u8]) -> Vec<u8> {
        let size = (8 + body.len()).next_multiple_of(8);
        let mut bytes = [id.to_le_bytes(), (size as u32).to_le_bytes()].concat();
        bytes.extend(body);
        bytes.resize(size, 0);
        bytes
    }

    pub fn min_version(major: u32) -> Vec<u8> {
        let words = [1, major << 16, major << 16, 0].map(u32::to_le_bytes);
        command(0x32, words.as_flattened())
    }

    pub fn signature() -> Vec<u8> {
        command(0x1d, &[0; 8])
    }

    /// A command that carries a path at the given offset.
    pub fn path(id: u32, path: &str) -> Vec<u8> {
        let offset: u32 = if id == RPATH { 12 } else { 24 };
        let mut body = offset.to_le_bytes().to_vec();
        body.resize(offset as usize - 8, 0);
        body.extend(path.bytes().chain([0]));
        command(id, &body)
    }

    pub fn build(cpu: u32, commands: &[Vec<u8>]) -> Vec<u8> {
        let size: usize = commands.iter().map(Vec::len).sum();
        let words = [
            0xfeed_facf,
            cpu,
            0,
            2,
            commands.len() as u32,
            size as u32,
            0,
            0,
        ];
        let mut file = words.map(u32::to_le_bytes).as_flattened().to_vec();
        commands.iter().for_each(|c| file.extend(c));
        file
    }

    pub fn universal(slices: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut file = [0xcafe_babe, slices.len() as u32]
            .map(u32::to_be_bytes)
            .concat();
        let mut offset = 0x1000;
        for (cpu, slice) in slices {
            let words = [*cpu, 0, offset, slice.len() as u32, 12];
            file.extend(words.map(u32::to_be_bytes).as_flattened());
            offset += 0x1000;
        }
        for (index, (_, slice)) in slices.iter().enumerate() {
            file.resize(0x1000 * (index + 1), 0);
            file.extend(slice);
        }
        file
    }
}

#[test]
fn accepts_a_plain_windows_program() {
    let binary = pe::build(
        &[
            ("KERNEL32.dll", &["CreateFileW", "ExitProcess"]),
            ("api-ms-win-crt-runtime-l1-1-0.dll", &["_exit"]),
        ],
        (6, 0),
    );
    let report = check_with(&binary, &[], &Options::default());
    assert_eq!(rules(&report), []);
    assert_eq!(report.identity.arches, ["x86_64"]);
    // `_exit` has no documented version, and the report has to admit that.
    assert_eq!(report.not_checked.len(), 1);
    assert!(
        report.not_checked[0].starts_with("1 imported"),
        "{:?}",
        report.not_checked
    );
}

#[test]
fn finds_missing_dlls() {
    let needs = |dll| pe::build(&[(dll, &["function"])], (6, 0));
    for (dll, rule, severity) in [
        ("VCRUNTIME140.dll", "win-vc-runtime", Severity::Error),
        ("VCRUNTIME140D.dll", "win-debug-runtime", Severity::Error),
        ("libgcc_s_seh-1.dll", "win-mingw-runtime", Severity::Error),
        ("sqlite3.dll", "win-unknown-dll", Severity::Warning),
    ] {
        let report = check_with(&needs(dll), &[], &Options::default());
        assert_eq!(rules(&report), [(rule, severity)], "{dll}");
        // Shipping the DLL settles it, whatever the case of its name.
        let report = check_with(&needs(dll), &[&dll.to_uppercase()], &Options::default());
        assert_eq!(rules(&report), [], "{dll}");
    }
}

#[test]
fn finds_functions_newer_than_the_oldest_windows() {
    let binary = pe::build(&[("kernel32.dll", &["SetThreadDescription"])], (6, 0));
    let report = check_with(&binary, &[], &options("10.0.10240", None));
    assert_eq!(rules(&report), [("win-api-too-new", Severity::Error)]);
    let report = check_with(&binary, &[], &options("10.0.14393", None));
    assert_eq!(rules(&report), []);
}

#[test]
fn compares_the_declared_windows_version() {
    let binary = pe::build(&[], (10, 0));
    let report = check_with(&binary, &[], &options("6.1", None));
    assert_eq!(rules(&report), [("win-subsystem-version", Severity::Error)]);
    assert!(!check_with(&binary, &[], &Options::default()).has_errors());
}

#[test]
fn compares_the_declared_macos_version() {
    let binary = macho::build(macho::X86_64, &[macho::min_version(14)]);
    let found = |min| rules(&check_with(&binary, &[], &options("10.0", min)));
    assert_eq!(found(None), [("mac-min-version", Severity::Info)]);
    assert_eq!(found(Some("11.0")), [("mac-min-version", Severity::Error)]);
    assert_eq!(found(Some("14.0")), []);
    let silent = macho::build(macho::X86_64, &[]);
    let report = check_with(&silent, &[], &options("10.0", Some("11.0")));
    assert_eq!(rules(&report), [("mac-no-version", Severity::Warning)]);
}

#[test]
fn requires_a_signature_on_apple_silicon_only() {
    let build = |cpu, signed: bool| {
        let mut commands = vec![macho::min_version(11)];
        commands.extend(signed.then(macho::signature));
        macho::build(cpu, &commands)
    };
    let found = |binary: &[u8]| rules(&check_with(binary, &[], &options("10.0", Some("11.0"))));
    assert_eq!(
        found(&build(macho::ARM64, false)),
        [("mac-unsigned", Severity::Error)]
    );
    assert_eq!(found(&build(macho::ARM64, true)), []);
    assert_eq!(found(&build(macho::X86_64, false)), []);
}

#[test]
fn finds_libraries_that_other_macs_lack() {
    let found = |commands: &[Vec<u8>], neighbours: &[&str]| {
        let all = [&[macho::min_version(11)], commands].concat();
        let binary = macho::build(macho::X86_64, &all);
        rules(&check_with(
            &binary,
            neighbours,
            &options("10.0", Some("11.0")),
        ))
    };
    let missing = ("mac-missing-dylib", Severity::Error);
    let load = |path| macho::path(macho::LOAD_DYLIB, path);
    let rpath = |path| macho::path(macho::RPATH, path);

    assert_eq!(found(&[load("/usr/lib/libSystem.B.dylib")], &[]), []);
    assert_eq!(
        found(&[load("/opt/homebrew/lib/libssl.3.dylib")], &[]),
        [("mac-foreign-dylib", Severity::Error)]
    );
    assert_eq!(
        found(
            &[macho::path(
                macho::LOAD_WEAK_DYLIB,
                "/usr/local/lib/x.dylib"
            )],
            &[]
        ),
        [("mac-foreign-dylib", Severity::Warning)]
    );

    let bundled = [load("@executable_path/lib/x.dylib")];
    assert_eq!(found(&bundled, &[]), [missing]);
    assert_eq!(found(&bundled, &["lib/x.dylib"]), []);

    let through_rpath = [load("@rpath/x.dylib"), rpath("@loader_path/lib/")];
    assert_eq!(found(&through_rpath, &[]), [missing]);
    assert_eq!(found(&through_rpath, &["lib/x.dylib"]), []);
    assert_eq!(found(&through_rpath[..1], &["x.dylib"]), [missing]);
    // Swift's libraries come with macOS.
    assert_eq!(
        found(
            &[load("@rpath/libswiftCore.dylib"), rpath("/usr/lib/swift")],
            &[]
        ),
        []
    );
}

#[test]
fn checks_every_part_of_a_universal_binary() {
    let part = |cpu| (cpu, macho::build(cpu, &[macho::min_version(11)]));
    let binary = macho::universal(&[part(macho::X86_64), part(macho::ARM64)]);
    let report = check_with(&binary, &[], &options("10.0", Some("11.0")));
    assert_eq!(report.identity.arches, ["x86_64", "arm64"]);
    assert_eq!(rules(&report), [("mac-unsigned", Severity::Error)]);
    assert_eq!(report.findings[0].arch.as_deref(), Some("arm64"));
}

#[test]
fn rejects_other_and_damaged_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file");
    let try_check = |data: &[u8]| {
        fs::write(&path, data).unwrap();
        check(&path, &Options::default()).map(|_| ())
    };
    assert!(matches!(try_check(b""), Err(Error::Unsupported)));
    assert!(matches!(try_check(b"#!/bin/sh\n"), Err(Error::Unsupported)));

    // Cut off anywhere, a binary may be rejected but must not cause a panic.
    let windows = pe::build(&[("kernel32.dll", &["CreateFileW"])], (6, 0));
    let mac = macho::build(
        macho::ARM64,
        &[macho::min_version(11), macho::path(macho::LOAD_DYLIB, "/x")],
    );
    for binary in [windows, mac] {
        for end in 0..binary.len() {
            let _ = try_check(&binary[..end]);
        }
    }
    assert!(matches!(
        check(Path::new("/nonexistent"), &Options::default()),
        Err(Error::Io(_))
    ));
}
