// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#[path = "../../crossbin-check/tests/binaries/mod.rs"]
mod binaries;

use std::{fs, path::Path, process::Command};

use binaries::pe;

fn check(dir: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_crossbin"))
        .arg("check")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    let text = |bytes| String::from_utf8(bytes).unwrap();
    (
        output.status.code(),
        text(output.stdout),
        text(output.stderr),
    )
}

#[test]
fn lists_a_problem_of_many_files_once() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("app")).unwrap();
    for name in ["a.dll", "b.dll", "c.dll", "d.dll", "e.dll"] {
        let library = pe::library(&["VCRUNTIME140.dll", "MSVCP140.dll"]);
        fs::write(dir.path().join("app").join(name), library).unwrap();
    }
    fs::write(dir.path().join("app/good.dll"), pe::library(&[])).unwrap();
    let (code, out, _) = check(dir.path(), &["app"]);
    assert_eq!(code, Some(1));
    let mut lines = out.lines();
    assert_eq!(
        lines.next(),
        Some("app: 6 binaries, 5 will not run everywhere")
    );
    assert!(lines.next().unwrap().contains("needs vcruntime140.dll"));
    assert_eq!(lines.next(), Some("    in a.dll, b.dll, c.dll and 2 more"));
    assert_eq!(out.matches("needs msvcp140.dll").count(), 1);
    assert_eq!(out.matches("help:").count(), 1);

    // Scripts still get every file.
    let (_, json, _) = check(dir.path(), &["--format", "json", "app"]);
    let reports: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(reports.as_array().unwrap().len(), 6);
}

#[test]
fn a_single_binary_gets_its_own_report() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.dll"), pe::library(&["KERNEL32.dll"])).unwrap();
    let (code, out, _) = check(dir.path(), &["a.dll"]);
    assert_eq!(
        (code, &*out),
        (Some(0), "a.dll (x86_64): no problems found\n")
    );
}

#[test]
fn directories_without_binaries_are_a_mistake() {
    let dir = tempfile::tempdir().unwrap();
    let (code, out, err) = check(dir.path(), &["."]);
    assert_eq!((code, &*out), (Some(2), ""));
    assert_eq!(err, "crossbin: .: contains no binaries\n");
}

#[test]
fn people_decide_what_counts() {
    let dir = tempfile::tempdir().unwrap();
    let library = pe::library(&["VCRUNTIME140.dll", "driver.dll"]);
    fs::write(dir.path().join("a.dll"), library).unwrap();
    let code = |args: &[&str]| check(dir.path(), &[&["a.dll"], args].concat()).0;
    let (runtime, unknown) = (
        ["--ignore", "win-vc-runtime"],
        ["--ignore", "win-unknown-dll"],
    );
    assert_eq!(code(&[]), Some(1));
    assert_eq!(code(&runtime), Some(0));
    assert_eq!(code(&[&runtime[..], &["--strict"]].concat()), Some(1));
    let both = [&runtime[..], &unknown, &["--strict"]].concat();
    assert_eq!(code(&both), Some(0));

    let (code, out, err) = check(dir.path(), &["a.dll", "--ignore", "win-nonsense"]);
    assert_eq!((code, &*out), (Some(2), ""));
    assert!(err.contains("no such rule"), "{err}");
}

#[test]
fn explains_its_rules() {
    let explain = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_crossbin"))
            .arg("explain")
            .args(args)
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        (output.status.code(), text)
    };
    let (code, list) = explain(&[]);
    assert_eq!(code, Some(0));
    for rule in list.lines() {
        let (code, text) = explain(&[rule]);
        assert_eq!(code, Some(0));
        let text = text.strip_prefix(&format!("{rule}\n\n")).unwrap();
        assert!(!text.trim().is_empty());
        assert!(!text.contains("\n## "), "{text}");
    }
    assert_eq!(explain(&["win-nonsense"]), (Some(2), String::new()));
}
