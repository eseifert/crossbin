// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What `crossbin compare` prints, and its exit codes.

#[path = "../../crossbin-check/tests/binaries/mod.rs"]
mod binaries;

use std::{fs, path::Path, process::Command};

use binaries::{elf, macho, pe};

fn compare(dir: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_crossbin"))
        .arg("compare")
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

fn for_glibc(version: &str) -> Vec<u8> {
    let file = elf::File {
        interpreter: "/lib64/ld-linux-x86-64.so.2",
        needed: &["libc.so.6"],
        wanted: &[("libc.so.6", version)],
        ..elf::File::default()
    };
    file.build()
}

fn write(dir: &Path, files: &[(&str, Vec<u8>)]) {
    for (name, data) in files {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
}

#[test]
fn says_what_got_worse_and_where() {
    let dir = tempfile::tempdir().unwrap();
    let app = |minimum| {
        let part = |cpu| {
            let commands = [macho::min_version(minimum), macho::signature()];
            (cpu, macho::build(cpu, &commands))
        };
        macho::universal(&[part(macho::X86_64), part(macho::ARM64)])
    };
    write(
        dir.path(),
        &[
            ("old/tool-1.0-linux", for_glibc("GLIBC_2.17")),
            ("old/tool-1.0-mac", app(12)),
            ("old/tool-1.0.exe", pe::build(&[], (6, 0))),
            ("new/tool-1.1-linux", for_glibc("GLIBC_2.34")),
            ("new/tool-1.1-mac", app(13)),
            ("new/other-arm.exe", pe::for_arm(pe::build(&[], (6, 0)))),
        ],
    );
    let (code, out, err) = compare(dir.path(), &["--min-windows", "10", "old", "new"]);
    assert_eq!((code, &*err), (Some(1), ""));
    let expected = "\
new: 2 files got worse and 1 package is gone since old
  error: needs glibc 2.34, up from 2.17 (linux-glibc-too-new)
    in tool-1.1-linux
  error: needs macOS 13.0, up from 12.0 (mac-min-version)
    in tool-1.1-mac
  warning: gone, or not recognised: tool-1.0.exe
  new, so not compared: other-arm.exe
  assumed: may need up to glibc 2.28 (--min-glibc)
  not checked: whether the oldest macOS version has every system function it uses, apart from C++
";
    assert_eq!(out, expected);

    let allowed = ["--min-glibc", "2.34", "--min-macos", "13", "old", "new"];
    let (code, out, _) = compare(dir.path(), &allowed);
    assert_eq!(code, Some(0));
    assert!(out.starts_with("new: 1 package is gone since old\n"));
    let strict = [&allowed[..], &["--strict"]].concat();
    assert_eq!(compare(dir.path(), &strict).0, Some(1));
    assert!(out.contains("  info: needs glibc 2.34, up from 2.17; up to 2.34 is allowed"));
}

#[test]
fn fails_for_warnings_only_if_asked_to() {
    let dir = tempfile::tempdir().unwrap();
    let needs = |dll| pe::build(&[(dll, &[])], (6, 0));
    let files = [
        ("old/a.exe", needs("kernel32.dll")),
        ("new/a.exe", needs("foo.dll")),
    ];
    write(dir.path(), &files);
    let (code, out, _) = compare(dir.path(), &["old", "new"]);
    assert_eq!(code, Some(0));
    let expected = "\
new: 1 file got worse since old
  warning: needs foo.dll: neither next to the binary nor known as part of Windows (win-unknown-dll)
    in a.exe
";
    assert!(out.starts_with(expected), "{out}");
    assert_eq!(compare(dir.path(), &["--strict", "old", "new"]).0, Some(1));
    assert_eq!(compare(dir.path(), &["--strict", "new", "new"]).0, Some(0));
}

#[test]
fn never_takes_a_damaged_release_for_a_good_one() {
    let dir = tempfile::tempdir().unwrap();
    let mut damaged = for_glibc("GLIBC_2.17");
    damaged.truncate(100);
    write(
        dir.path(),
        &[
            ("good/tool", for_glibc("GLIBC_2.17")),
            ("bad/tool", for_glibc("GLIBC_2.17")),
            ("bad/lib.so", damaged),
            ("bad/setup.msi", vec![]),
            ("empty/readme", vec![]),
        ],
    );
    for args in [["good", "bad"], ["bad", "good"]] {
        let (code, out, err) = compare(dir.path(), &args);
        assert_eq!(code, Some(2), "{args:?}");
        assert!(
            out.lines()
                .next()
                .unwrap()
                .ends_with(", 2 files not checked")
        );
        assert!(err.contains("lib.so: damaged file"), "{err}");
    }
    let (code, _, err) = compare(dir.path(), &["good", "empty"]);
    assert_eq!(code, Some(2));
    assert!(err.contains("empty: contains no binaries"), "{err}");

    let (_, json, _) = compare(dir.path(), &["--format", "json", "good", "bad"]);
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["version"], 1);
    assert_eq!(json["changes"], serde_json::json!([]));
    let paths: Vec<_> = (json["not_checked"].as_array().unwrap().iter())
        .map(|file| Path::new(file["path"].as_str().unwrap()))
        .collect();
    assert_eq!(paths, [Path::new("bad/lib.so"), Path::new("bad/setup.msi")]);
    let pair = serde_json::json!({"old": "good/tool", "new": "bad/tool"});
    assert_eq!(json["packages"], serde_json::json!([pair]));
}
