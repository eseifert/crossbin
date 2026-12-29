// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Runs `crossbin doctor` on machines made of shell scripts.

#![cfg(target_os = "linux")]

use std::{fs, os::unix::fs::symlink, process::Command};

use tempfile::TempDir;

const WINE: (&str, &str) = ("wine", "echo 'wine-11.0 (Test)'");
const CARGO: (&str, &str) = ("cargo", "[ \"$1\" = build ] || exit 7");
const GO: (&str, &str) = (
    "go",
    "[ \"$GOOS\" = windows ] || exit 3\n[ \"$1\" = build ] && exit\necho 'exit status 7' >&2; exit 1",
);

/// Exit code and output on a machine that has only these programs.
fn doctor(programs: &[(&str, &str)], tools: &[&str]) -> (i32, String) {
    let dir: TempDir = tempfile::tempdir().unwrap();
    for (name, body) in programs {
        // See there why this is not written directly.
        let stub = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../crossbin-run/tests/fake-emulator.sh"
        );
        fs::write(dir.path().join(format!("{name}.body")), body).unwrap();
        symlink(stub, dir.path().join(name)).unwrap();
    }
    for tool in tools {
        fs::write(dir.path().join(format!("{tool}.exe")), "").unwrap();
    }
    let wine_path = format!(
        "C:\\other;Z:{}",
        dir.path().to_str().unwrap().replace('/', "\\")
    );
    let output = Command::new(env!("CARGO_BIN_EXE_crossbin"))
        .arg("doctor")
        .env_clear()
        .env("PATH", dir.path())
        .env("WINEPATH", wine_path)
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    (output.status.code().unwrap(), text)
}

#[test]
fn needs_an_emulator() {
    let (code, text) = doctor(&[CARGO], &[]);
    assert_eq!(code, 1);
    assert!(text.contains("missing  Wine: "), "{text}");
    assert!(text.contains("ok       Cargo: builds Windows"), "{text}");
    assert!(!text.contains("Go: "), "{text}");
    assert!(!text.contains("Tools"), "{text}");
}

#[test]
fn is_content_with_a_complete_setup() {
    let (code, text) = doctor(&[WINE, CARGO, GO], &["sh", "echo"]);
    assert_eq!(code, 0);
    let missing: Vec<&str> = text.lines().filter(|l| l.starts_with("missing")).collect();
    assert_eq!(missing.len(), 1, "{text}");
    assert!(missing[0].contains("Darling"), "{text}");
    assert_eq!(text.matches("builds and runs Windows").count(), 2, "{text}");
}

#[test]
fn explains_what_is_missing() {
    let fails = |message| format!("echo \"{message}\" >&2; exit 101");
    let cases = [
        (
            fails("error[E0463]: can't find crate for \\`std\\`"),
            "rustup target add",
        ),
        (
            fails("error: linker \\`x86_64-w64-mingw32-gcc\\` not found"),
            "apt install",
        ),
        (
            fails("ld: cannot find -lgcc_eh: No such file"),
            "INPUT(-lgcc)",
        ),
        (
            fails("   Compiling x\nerror: out of cheese"),
            "Cargo: error: out of cheese",
        ),
        (
            "[ \"$1\" = build ] || exit 101".to_owned(),
            "_RUNNER=\"crossbin run\"",
        ),
    ];
    for (cargo, expected) in cases {
        let (code, text) = doctor(&[WINE, ("cargo", &cargo), GO], &["sh"]);
        assert_eq!(code, 0);
        assert!(text.contains("missing  Cargo: "), "{text}");
        assert!(text.contains(expected), "{expected}: {text}");
        assert!(text.contains("no Windows version of echo\n"), "{text}");
    }
    let (_, text) = doctor(&[WINE, ("go", "[ \"$1\" = build ]")], &[]);
    assert!(text.contains("no Windows version of sh and echo"), "{text}");
    assert!(text.contains("go_windows_amd64_exec"), "{text}");
}
