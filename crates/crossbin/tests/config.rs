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
    let nothing = if cfg!(windows) { "NUL" } else { "/dev/null" };
    let none = ["compare", "--config", nothing, "old", "new"];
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

fn needs(dlls: &[&str]) -> Vec<u8> {
    let dlls: Vec<(&str, &[&str])> = dlls.iter().map(|dll| (*dll, &[][..])).collect();
    pe::build(&dlls, (6, 0))
}

#[test]
fn accepts_known_problems_but_shows_them() {
    let config = r#"
[[accept]]
rule = "win-vc-runtime"
files = ["bin/*.exe"]
reason = "The installer installs the runtime"

[[accept]]
rule = "win-unknown-dll"
library = "vulkan-1.dll"
reason = "Comes with the graphics driver"
"#;
    let dir = directory(&[
        (
            "dist/bin/a.exe",
            needs(&["vcruntime140.dll", "vulkan-1.dll"]),
        ),
        ("dist/bin/b.exe", needs(&["vcruntime140.dll"])),
        ("crossbin.toml", config.into()),
    ]);
    let (code, out, err) = crossbin(dir.path(), &["check", "--strict", "dist"]);
    assert_eq!((code, &*err), (Some(0), ""));
    let expected = "\
dist: 2 binaries, only accepted problems
  accepted: win-vc-runtime in bin/a.exe, bin/b.exe: The installer installs the runtime
  accepted: win-unknown-dll for vulkan-1.dll in bin/a.exe: Comes with the graphics driver
";
    assert!(out.starts_with(expected), "{out}");

    let (_, json, _) = crossbin(dir.path(), &["check", "--format", "json", "dist"]);
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["accepted"].as_array().unwrap().len(), 3);
    let first = &json["accepted"][0];
    assert_eq!(first["path"], "dist/bin/a.exe");
    assert_eq!(
        (&first["rule"], &first["severity"]),
        (&"win-vc-runtime".into(), &"error".into())
    );
    assert_eq!(first["reason"], "The installer installs the runtime");
    assert_eq!(json["files"][0]["findings"], serde_json::json!([]));

    // Neither other files nor other libraries are covered.
    fs::write(
        dir.path().join("dist/c.exe"),
        needs(&["vcruntime140.dll", "foo.dll"]),
    )
    .unwrap();
    let (code, out, _) = crossbin(dir.path(), &["check", "dist"]);
    assert_eq!(code, Some(1));
    assert!(
        out.starts_with("dist: 3 binaries, 1 will not run everywhere\n"),
        "{out}"
    );
    assert!(out.contains("(win-vc-runtime)\n    in c.exe\n"), "{out}");
    assert!(out.contains("needs foo.dll"), "{out}");
    assert_eq!(out.matches("accepted:").count(), 2);
}

#[test]
fn accepts_known_problems_when_comparing() {
    let config = "[[accept]]\nrule = \"win-vc-runtime\"\nreason = \"The installer has it\"\n";
    let dir = directory(&[
        ("old/a.exe", needs(&["kernel32.dll"])),
        ("new/a.exe", needs(&["vcruntime140.dll"])),
        ("crossbin.toml", config.into()),
    ]);
    let (code, out, _) = crossbin(dir.path(), &["compare", "old", "new"]);
    assert_eq!(code, Some(0));
    let expected = "\
new: only accepted problems are new since old
  accepted: win-vc-runtime in a.exe: The installer has it
";
    assert!(out.starts_with(expected), "{out}");
}

#[test]
fn names_exceptions_that_nothing_needs() {
    let config = r#"
[[accept]]
rule = "win-vc-runtime"
files = ["a.exe"]
reason = "It was so in 1.0"

[[accept]]
rule = "win-vc-runtime"
files = ["old.exe"]
reason = "It was so in 0.9"
"#;
    let dir = directory(&[("dist/a.exe", needs(&[])), ("crossbin.toml", config.into())]);
    let (code, _, err) = crossbin(dir.path(), &["check", "dist"]);
    assert_eq!(code, Some(0));
    let start = "crossbin: crossbin.toml: the exception for win-vc-runtime is not needed";
    let expected = [
        format!("{start}: its files do not have this problem"),
        format!("{start}: there are no such files here"),
    ];
    assert_eq!(err.lines().collect::<Vec<_>>(), expected);
}

#[test]
fn exceptions_need_a_rule_and_a_reason() {
    let dir = directory(&[("dist/a.exe", needs(&[]))]);
    for (config, message) in [
        ("rule = \"win-vc-runtime\"", "missing field `reason`"),
        (
            "rule = \"win-vc-runtime\"\nreason = \" \"",
            "the reason is empty",
        ),
        (
            "rule = \"win-foo\"\nreason = \"a\"",
            "win-foo: no such rule",
        ),
        ("reason = \"a\"", "missing field `rule`"),
        (
            "rule = \"win-vc-runtime\"\nreason = \"a\"\npath = \"b\"",
            "unknown field `path`",
        ),
    ] {
        let config = format!("[[accept]]\n{config}\n");
        fs::write(dir.path().join("crossbin.toml"), config).unwrap();
        let (code, _, err) = crossbin(dir.path(), &["check", "dist"]);
        assert_eq!(code, Some(2));
        assert!(err.contains(message), "{err}");
    }
}

#[test]
fn fails_if_a_system_is_missing() {
    let mac = |cpu| {
        let commands = [macho::min_version(11), macho::signature()];
        (cpu, macho::build(cpu, &commands))
    };
    let config = "contains = [\"windows-x86_64\", \"macos-arm64\", \"linux-x64\"]\n";
    let dir = directory(&[
        ("dist/linux/tool", for_glibc("GLIBC_2.17")),
        ("dist/win/tool.exe", needs(&[])),
        // A library is not enough if the others are programs.
        ("dist/win/plugin.dll", pe::for_arm(pe::library(&[]))),
        (
            "dist/mac/tool",
            macho::universal(&[mac(macho::X86_64), mac(macho::ARM64)]),
        ),
        ("crossbin.toml", config.into()),
    ]);
    let check = |args: &[&str]| crossbin(dir.path(), &[&["check"], args, &["dist"]].concat());
    let (code, out, _) = check(&[]);
    assert_eq!(code, Some(0), "{out}");
    assert!(!out.contains("there is nothing"), "{out}");

    // The option replaces the setting.
    let (code, out, _) = check(&["--contains", "windows-arm64"]);
    assert_eq!(code, Some(1));
    let last = "error: there is nothing for windows-arm64, which --contains asks for; \
                found windows-x86_64, macos-arm64, macos-x86_64, linux-x86_64";
    assert_eq!(out.lines().last(), Some(last));

    fs::remove_file(dir.path().join("dist/mac/tool")).unwrap();
    fs::write(dir.path().join("dist/tool.dmg"), "").unwrap();
    let (code, out, _) = check(&[]);
    assert_eq!(code, Some(1));
    let last = "error: there is nothing for macos-arm64, which crossbin.toml asks for; \
                found windows-x86_64, linux-x86_64, but some files were not checked";
    assert_eq!(out.lines().last(), Some(last));

    // No format hides it.
    let (_, json, _) = check(&["--format", "json"]);
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["missing"], serde_json::json!(["macos-arm64"]));
    let (_, notes, _) = check(&["--format", "github"]);
    assert!(notes.contains("::error title=Crossbin::there is nothing for macos-arm64"));
    let (_, issues, _) = check(&["--format", "gitlab"]);
    let issues: serde_json::Value = serde_json::from_str(&issues).unwrap();
    assert_eq!(issues[0]["check_name"], "contains");
    assert_eq!(issues[0]["location"]["path"], "dist");
}

#[test]
fn libraries_count_in_packages_without_programs() {
    let dir = directory(&[("dist/module.so", {
        let file = elf::File {
            machine: elf::ARM64,
            ..elf::File::default()
        };
        file.build()
    })]);
    let code = |system| crossbin(dir.path(), &["check", "--contains", system, "dist"]).0;
    assert_eq!(code("linux-aarch64"), Some(0));
    assert_eq!(code("linux-x86_64"), Some(1));
    let (code, _, err) = crossbin(dir.path(), &["check", "--contains", "arm64", "dist"]);
    assert_eq!(code, Some(2));
    assert!(err.contains("as in macos-arm64"), "{err}");
}
