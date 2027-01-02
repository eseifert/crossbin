// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Checks hand-built binaries that contain just the headers under test.

mod binaries;

use std::{fs, path::Path};

use binaries::{elf, macho, pe};
use crossbin_check::{Error, Finding, Gap, Options, Report, Severity, check};
use sha2::{Digest, Sha256};

fn options(min_windows: &str, min_macos: Option<&str>) -> Options {
    Options {
        min_windows: min_windows.parse().unwrap(),
        min_macos: min_macos.map(|v| v.parse().unwrap()),
        min_glibc: None,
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
    assert_eq!(report.not_checked, [Gap::WindowsFunctions(1)]);
}

#[test]
fn says_what_upx_hides() {
    // These bytes mean nothing in the headers of each format.
    let packed = |mut file: Vec<u8>, at: usize| {
        file[at..at + 4].copy_from_slice(b"UPX!");
        file
    };
    let program = macho::build(macho::X86_64, &[macho::min_version(11)]);
    let universal = macho::universal(&[
        (macho::ARM64, program.clone()),
        (macho::X86_64, packed(program.clone(), 28)),
    ]);
    let windows = pe::build(&[("KERNEL32.dll", &["ExitProcess"])], (6, 0));
    let linux = elf::File {
        interpreter: "/lib64/ld-linux-x86-64.so.2",
        ..elf::File::default()
    };
    for (file, at) in [(linux.build(), 9), (program, 28), (windows, 32)] {
        let report = check_with(&file, &[], &Options::default());
        assert!(!report.not_checked.contains(&Gap::Upx));
        assert!(!report.needs.is_empty());
        let report = check_with(&packed(file, at), &[], &Options::default());
        assert!(report.not_checked.contains(&Gap::Upx));
        // They would only be those of the part that unpacks the program.
        assert!(report.needs.is_empty());
    }
    let report = check_with(&universal, &[], &Options::default());
    assert!(report.not_checked.contains(&Gap::Upx));
}

#[test]
fn recognises_installers() {
    let packed = |mut file: Vec<u8>, rest: &[u8]| {
        file.extend(rest);
        let report = check_with(&file, &[], &Options::default());
        report.not_checked.contains(&Gap::PackedFiles)
    };
    for (rest, installer) in [
        (&b"zlb\x1a]\0\0\x80\0"[..], true),
        (b"MSCF\0\0\0\0\x19\x07\x05\0", true),
        (b"\0\0\0\0\xef\xbe\xad\xdeNullsoftInst", true),
        (b";!@Install@!UTF-8!\nTitle=\"x\"", true),
        (b"", false),
        (b"some settings, and MSCF", false),
    ] {
        assert_eq!(packed(pe::build(&[], (6, 0)), rest), installer, "{rest:?}");
        assert!(!packed(pe::library(&[]), rest), "{rest:?}");
    }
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
fn reads_names_that_another_tool_has_moved() {
    let binary = pe::build(&[("a.dll", &["function"])], (6, 0));
    let binary = pe::move_name(binary, "a-0123456789abcdef.dll");
    let report = check_with(&binary, &[], &Options::default());
    assert!(
        report.findings[0]
            .message
            .contains("a-0123456789abcdef.dll")
    );
}

#[test]
fn finds_functions_newer_than_the_oldest_windows() {
    let functions = [
        "SetThreadDescription",
        "CreateFileW",
        "GetThreadDescription",
    ];
    let binary = pe::build(&[("kernel32.dll", &functions)], (6, 0));
    let report = check_with(&binary, &[], &options("10.0.10240", None));
    assert_eq!(rules(&report), [("win-api-too-new", Severity::Error)]);
    let message = &report.findings[0].message;
    assert!(
        message.starts_with("SetThreadDescription, GetThreadDescription (kernel32.dll) are"),
        "{message}"
    );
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
fn notices_programs_in_go_for_new_processors() {
    let found = |level: char| {
        let mut file = pe::build(&[], (6, 1));
        let settings = format!("build\tGOARCH=amd64\nbuild\tGOAMD64=v{level}\n");
        file.extend(b"\xff Go buildinf:\x08\x02");
        file.extend([0; 16]);
        file.extend(b"\x06go1.27");
        file.push(settings.len() as u8);
        file.extend(settings.bytes());
        rules(&check_with(&file, &[], &Options::default()))
    };
    assert_eq!(found('1'), []);
    assert_eq!(found('2'), [("win-cpu-too-new", Severity::Warning)]);
    assert_eq!(found('3'), [("win-cpu-too-new", Severity::Error)]);
}

#[test]
fn a_windows_version_without_a_build_is_its_first_release() {
    let imports: &[(&str, &[&str])] = &[("KERNEL32.dll", &["AcquireSRWLockExclusive"])];
    let vista = pe::build(imports, (6, 0));
    let rules = |oldest| rules(&check_with(&vista, &[], &options(oldest, None)));
    assert_eq!(rules("6.0"), []);
    assert_eq!(rules("6.0.6000"), []);
    let errors = ["win-subsystem-version", "win-api-too-new"];
    assert_eq!(rules("5.1"), errors.map(|rule| (rule, Severity::Error)));

    let xp = pe::build(&[("KERNEL32.dll", &["ActivateActCtx"])], (5, 1));
    let report = check_with(&xp, &[], &options("5.1", None));
    assert_eq!(report.findings.len(), 0);
}

#[test]
fn knows_when_macos_got_parts_of_the_cpp_library() {
    let build = |library, minimum, needs: &[(u8, &str)]| {
        let commands = [
            macho::min_version(minimum),
            macho::path(macho::LOAD_DYLIB, library),
        ];
        macho::with_symbols(macho::build(macho::X86_64, &commands), needs, &[])
    };
    let system = "/usr/lib/libc++.1.dylib";
    let pmr = [
        (1, "__ZNSt3__15mutex4lockEv"),
        (1, "__ZNSt3__13pmr15memory_resourceD2Ev"),
    ];
    let error = [("mac-api-too-new", Severity::Error)];
    let found = |binary: &[u8], oldest| {
        let mut found = rules(&check_with(binary, &[], &options("10.0", oldest)));
        found.retain(|(rule, _)| *rule == "mac-api-too-new");
        found
    };
    assert_eq!(found(&build(system, 13, &pmr), None), error);
    assert_eq!(found(&build(system, 13, &pmr[..1]), None), []);
    assert_eq!(found(&build(system, 14, &pmr), None), []);
    // Nobody wants to run it on macOS 13.
    assert_eq!(found(&build(system, 13, &pmr), Some("14")), []);
    // Some projects bring the library along.
    assert_eq!(found(&build("@rpath/libc++.1.dylib", 13, &pmr), None), []);
}

#[test]
fn knows_when_macos_got_the_libraries_of_swift() {
    let commands = |load, library, minimum| {
        [
            macho::min_version(minimum),
            macho::path(macho::RPATH, "/usr/lib/swift"),
            macho::path(macho::RPATH, "@loader_path"),
            macho::path(load, library),
        ]
    };
    let program =
        |load, library, minimum| macho::build(macho::X86_64, &commands(load, library, minimum));
    let found = |binary: &[u8], neighbours: &[&str], oldest| {
        let mut found = rules(&check_with(binary, neighbours, &options("10.0", oldest)));
        found.retain(|(rule, _)| rule.starts_with("mac-") && *rule != "mac-min-version");
        found
    };
    let error = [("mac-api-too-new", Severity::Error)];
    let load = macho::LOAD_DYLIB;
    let span = "@rpath/libswiftCompatibilitySpan.dylib";
    assert_eq!(found(&program(load, span, 14), &[], None), error);
    assert_eq!(found(&program(load, span, 26), &[], None), []);
    assert_eq!(found(&program(load, span, 14), &[], Some("26")), []);
    let concurrency = "/usr/lib/swift/libswift_Concurrency.dylib";
    assert_eq!(found(&program(load, concurrency, 11), &[], None), error);
    assert_eq!(found(&program(load, concurrency, 12), &[], None), []);
    // Swift marks what it can do without.
    let optional = program(macho::LOAD_WEAK_DYLIB, span, 14);
    assert_eq!(found(&optional, &[], None), []);
    // Xcode puts the library into the app.
    let own = ["libswiftCompatibilitySpan.dylib"];
    assert_eq!(found(&program(load, span, 14), &own, None), []);
    // The program that loads a plugin may have it.
    let plugin = macho::library(macho::X86_64, &commands(load, span, 14));
    let warning = [("mac-api-too-new", Severity::Warning)];
    assert_eq!(found(&plugin, &[], None), warning);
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
    let other = [load("@rpath/x.dylib"), rpath("/usr/lib/swift")];
    assert_eq!(found(&other, &[]), [missing]);
}

#[test]
fn finds_duplicate_rpaths() {
    let found = |sdk, rpaths: &[&str]| {
        let mut commands = vec![macho::versions(11, sdk), macho::signature()];
        commands.extend(rpaths.iter().map(|path| macho::path(macho::RPATH, path)));
        let binary = macho::build(macho::ARM64, &commands);
        let report = check_with(&binary, &[], &options("10", Some("11")));
        rules(&report)
    };
    let refused = [("mac-duplicate-rpath", Severity::Error)];
    assert_eq!(found(15, &["@loader_path", "/a", "@loader_path"]), refused);
    assert_eq!(found(14, &["@loader_path", "/a", "@loader_path"]), []);
    assert_eq!(found(15, &["@loader_path", "@loader_path/"]), []);
}

/// A binary with a signature that covers it in pages of 256 bytes.
fn signed(cpu: u32) -> Vec<u8> {
    const PAGE: usize = 256;
    let code = 600_u32;
    let mut place = macho::signature();
    place[8..12].copy_from_slice(&code.to_le_bytes());
    place[12..16].copy_from_slice(&1000_u32.to_le_bytes());
    let mut file = macho::build(cpu, &[macho::min_version(11), place]);
    file.resize(code as usize, 7);

    let hashes: Vec<u8> = file.chunks(PAGE).flat_map(Sha256::digest).collect();
    let length = 44 + hashes.len() as u32;
    let words = [0xfade_0cc0, 20 + length, 1, 0, 20];
    file.extend(words.map(u32::to_be_bytes).as_flattened());
    let directory = [0xfade_0c02, length, 0x20000, 2, 44, 0, 0, 3, code];
    file.extend(directory.map(u32::to_be_bytes).as_flattened());
    file.extend([32, 2, 0, PAGE.ilog2() as u8, 0, 0, 0, 0]);
    file.extend(hashes);
    file.resize(code as usize + 1000, 0);
    file
}

#[test]
fn notices_changes_after_signing() {
    for (cpu, severity) in [
        (macho::ARM64, Severity::Error),
        (macho::X86_64, Severity::Warning),
    ] {
        let found = |binary: &[u8]| rules(&check_with(binary, &[], &options("10", Some("11"))));
        let mut binary = signed(cpu);
        assert_eq!(found(&binary), []);
        // Only part of the last page is used.
        binary[599] ^= 1;
        assert_eq!(found(&binary), [("mac-broken-signature", severity)]);
        binary[599] ^= 1;
        *binary.last_mut().unwrap() ^= 1;
        assert_eq!(found(&binary), []);
    }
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

#[test]
fn understands_the_names_of_windows_versions() {
    // Documented for Windows 8, 8.1 and the first Windows 10.
    let needs = |function, declared| pe::build(&[("kernel32.dll", &[function])], declared);
    let since_8 = needs("GetSystemTimePreciseAsFileTime", (6, 0));
    let clean =
        |binary: &[u8], oldest| rules(&check_with(binary, &[], &options(oldest, None))).is_empty();
    for oldest in ["6.2", "8", "8.0", "6.3", "8.1", "10", "11"] {
        assert!(clean(&since_8, oldest), "{oldest}");
    }
    for oldest in ["6.1", "7"] {
        assert!(!clean(&since_8, oldest), "{oldest}");
    }
    // The number in the file for Windows 8.1 is 6.3.
    let for_8_1 = needs("CreateFileW", (6, 3));
    assert!(clean(&for_8_1, "8.1") && clean(&for_8_1, "10"));
    assert!(!clean(&for_8_1, "8.0") && !clean(&for_8_1, "7"));
    let for_10 = needs("CreateFileW", (10, 0));
    assert!(clean(&for_10, "10") && !clean(&for_10, "8.1"));
}

#[test]
fn does_not_ask_for_macos_10_on_apple_silicon() {
    let binary =
        |cpu, version| macho::build(cpu, &[macho::min_version(version), macho::signature()]);
    let options = options("10", Some("10.15"));
    let errors = |cpu, version| check_with(&binary(cpu, version), &[], &options).has_errors();
    assert!(!errors(macho::ARM64, 11));
    assert!(errors(macho::ARM64, 12));
    assert!(errors(macho::X86_64, 11));
}

#[test]
fn offers_a_fix_that_fits_the_compiler() {
    let fix = |dll, traces: &str| {
        let mut binary = pe::library(&[dll]);
        binary.extend(traces.as_bytes());
        let report = check_with(&binary, &[], &Options::default());
        assert!(report.findings[0].help.is_some());
        report.findings[0].fix.as_ref().map(|fix| fix.line.clone())
    };
    let rust = format!("/rustc/{}/library/std", "0123456789".repeat(4));
    let mingw = "Mingw-w64 runtime failure";
    let line = fix("VCRUNTIME140.dll", &rust).unwrap();
    assert!(line.starts_with("CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="));
    let line = fix("libstdc++-6.dll", &rust).unwrap();
    assert_eq!(line, "CXXSTDLIB_x86_64_pc_windows_gnu=\"static=stdc++\"");
    assert_eq!(fix("libgcc_s_seh-1.dll", &rust), None);
    let line = fix("libgcc_s_seh-1.dll", mingw).unwrap();
    assert_eq!(line, "LDFLAGS=\"-static\"");
    // Nobody knows what would help, or nothing does.
    assert_eq!(fix("VCRUNTIME140.dll", ""), None);
    assert_eq!(fix("vcomp140.dll", &rust), None);
}

#[test]
fn offers_the_macos_version_that_was_asked_for() {
    let build = |cpu| macho::build(cpu, &[macho::min_version(26), macho::signature()]);
    let line = |cpu, oldest| {
        let report = check_with(&build(cpu), &[], &options("10", Some(oldest)));
        report.findings[0].fix.as_ref().unwrap().line.clone()
    };
    let asked = line(macho::X86_64, "10.13");
    assert_eq!(asked, "MACOSX_DEPLOYMENT_TARGET=\"10.13\"");
    let possible = line(macho::ARM64, "10.13");
    assert_eq!(possible, "MACOSX_DEPLOYMENT_TARGET=\"11.0\"");
}
