// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The file `crossbin.toml`.

#[path = "../../crossbin-check/tests/binaries/mod.rs"]
mod binaries;

use std::{fs, path::Path, process::Command};

use binaries::{elf, macho, pe};
use tempfile::TempDir;

/// Runs a command in a directory and returns the exit code, the output and the
/// errors.
fn crossbin(dir: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_crossbin"))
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

fn directory(files: &[(&str, Vec<u8>)]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, data) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    dir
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

fn for_macos(minimum: u32) -> Vec<u8> {
    let commands = [macho::min_version(minimum), macho::signature()];
    macho::build(macho::ARM64, &commands)
}

#[test]
fn names_the_oldest_systems() {
    let config = "min-windows = \"8.1\"\nmin-macos = \"12\"\nmin-glibc = \"2.35\"\n";
    let dir = directory(&[
        ("dist/tool", for_glibc("GLIBC_2.35")),
        ("dist/tool.exe", pe::build(&[], (10, 0))),
        ("dist/tool-mac", for_macos(13)),
        ("crossbin.toml", config.into()),
        ("other.toml", "min-glibc = \"2.17\"\n".into()),
    ]);
    let (code, out, _) = crossbin(dir.path(), &["check", "dist"]);
    assert_eq!(code, Some(1));
    // Everybody should see where the versions come from.
    for line in [
        "  assumed: has to work on Windows 8.1 and later (crossbin.toml)\n",
        "  assumed: has to work with glibc 2.35 and later (crossbin.toml)\n",
        "  assumed: has to work on macOS 12.0 and later (crossbin.toml)\n",
        "requires macOS 13.0, but 12.0 has to work",
        "newer than 8.1",
    ] {
        assert!(out.contains(line), "{line} is not in {out}");
    }
    assert!(!out.contains("needs glibc"), "{out}");

    // Options win.
    let options = ["check", "--min-glibc", "2.34", "--min-macos", "13", "dist"];
    let (_, out, _) = crossbin(dir.path(), &options);
    assert!(out.contains("needs glibc 2.35, but 2.34 has to work"));
    assert!(!out.contains("requires macOS"), "{out}");
    assert_eq!(out.matches("assumed:").count(), 1, "{out}");

    let (_, out, _) = crossbin(dir.path(), &["check", "--config", "other.toml", "dist"]);
    assert!(out.contains("needs glibc 2.35, but 2.17 has to work"));
    assert!(out.contains("glibc 2.17 and later (other.toml)"));
    assert!(out.contains("Windows 10.0.17763 and later (--min-windows)"));
}

#[test]
fn is_never_taken_from_the_files_that_are_checked() {
    let dir = directory(&[
        ("dist/tool", for_glibc("GLIBC_2.35")),
        ("dist/crossbin.toml", "min-glibc = \"2.35\"\n".into()),
    ]);
    let (code, out, _) = crossbin(dir.path(), &["check", "dist"]);
    assert_eq!(code, Some(1));
    assert!(out.contains("needs glibc 2.35, but 2.28 has to work"));
}

#[test]
fn allows_versions_when_comparing() {
    let dir = directory(&[
        ("old/tool", for_glibc("GLIBC_2.17")),
        ("new/tool", for_glibc("GLIBC_2.35")),
        ("crossbin.toml", "min-glibc = \"2.35\"\n".into()),
    ]);
    let (code, out, _) = crossbin(dir.path(), &["compare", "old", "new"]);
    assert_eq!(code, Some(0));
    assert!(out.contains("  assumed: may need up to glibc 2.35 (crossbin.toml)\n"));
    let none = ["compare", "--config", "/dev/null", "old", "new"];
    assert_eq!(crossbin(dir.path(), &none).0, Some(1));
}

#[test]
fn says_what_is_wrong_with_it() {
    let dir = directory(&[("dist/tool", for_glibc("GLIBC_2.17"))]);
    let error = |config: &str| {
        fs::write(dir.path().join("crossbin.toml"), config).unwrap();
        let (code, out, err) = crossbin(dir.path(), &["check", "dist"]);
        assert_eq!((code, &*out), (Some(2), ""), "{config}");
        err
    };
    for (config, message) in [
        (
            "\nmin-macos = 11.0",
            "line 2: invalid type: floating point `11.0`, expected a version in quotes, such as \"11.0\"",
        ),
        ("min-macos = \"new\"", "line 1: "),
        ("min-window = \"10\"", "line 1: unknown field `min-window`"),
        ("min-windows = ", "line 1: "),
    ] {
        let err = error(config);
        let start = format!("crossbin: crossbin.toml, {message}");
        assert!(err.starts_with(&start), "{err}");
    }
    let (code, _, err) = crossbin(dir.path(), &["check", "--config", "none.toml", "dist"]);
    assert_eq!(code, Some(2));
    assert!(err.starts_with("crossbin: none.toml: "), "{err}");
}
