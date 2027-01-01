// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#[path = "../../crossbin-check/tests/binaries/mod.rs"]
mod binaries;

use std::{collections::BTreeSet, fs, path::Path, process::Command};

use binaries::{elf, pe};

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
    let json: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(json["files"].as_array().unwrap().len(), 6);
}

#[test]
fn begins_with_the_problems_of_programs() {
    let dir = tempfile::tempdir().unwrap();
    let file = |interpreter, needed: &[&str]| {
        let file = elf::File {
            interpreter,
            needed,
            runpath: "$ORIGIN",
            ..elf::File::default()
        };
        file.build()
    };
    let loader = "/lib64/ld-linux-x86-64.so.2";
    fs::create_dir(dir.path().join("app")).unwrap();
    for (name, data) in [
        ("helper", file(loader, &["libtool.so"])),
        ("liba.so", file("", &["libtool.so"])),
        ("libtool.so", file("", &["libfoo.so.1"])),
        ("libz.so", file("", &["libbar.so.1"])),
        ("main", file(loader, &["liba.so", "libz.so"])),
        ("plugin1.so", file("", &["libfoo.so.1", "libbaz.so.1"])),
        ("plugin2.so", file("", &["libbaz.so.1"])),
        ("plugin3.so", file("", &["libbaz.so.1"])),
    ] {
        fs::write(dir.path().join("app").join(name), data).unwrap();
    }
    let (_, out, _) = check(dir.path(), &["--min-glibc", "2.28", "app"]);
    let lines = out.lines().filter(|line| !line.contains("help:"));
    let why = "neither in the package nor the same on every distribution (linux-missing-library)";
    let expected = [
        "app: 8 binaries, 5 may not run everywhere",
        &format!("  warning: needs libfoo.so.1: {why}"),
        "    in libtool.so, plugin1.so",
        "    needed by helper, main",
        &format!("  warning: needs libbar.so.1: {why}"),
        "    in libz.so",
        "    needed by main",
        &format!("  warning: needs libbaz.so.1: {why}"),
        "    in plugin1.so, plugin2.so, plugin3.so, which no program links",
    ];
    assert_eq!(lines.collect::<Vec<_>>(), expected);

    let (_, out, _) = check(dir.path(), &["--format", "github", "app"]);
    assert!(out.contains("%0Ain libz.so%0Aneeded by main%0A"), "{out}");
}

#[test]
fn a_single_binary_gets_its_own_report() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.dll"), pe::library(&["KERNEL32.dll"])).unwrap();
    let result = "a.dll (x86_64): no problems found\n";
    let (code, out, _) = check(dir.path(), &["--min-windows", "10", "a.dll"]);
    assert_eq!((code, &*out), (Some(0), result));

    // People should know what the result is based on.
    let (code, out, _) = check(dir.path(), &["--min-macos", "11", "a.dll"]);
    let assumed = "  assumed: has to work on Windows 10.0.17763 and later (--min-windows)\n";
    assert_eq!((code, out), (Some(0), format!("{result}{assumed}")));

    let library = elf::File {
        wanted: &[("libc.so.6", "GLIBC_2.34")],
        functions: &[("dlsym", 0)],
        ..elf::File::default()
    };
    fs::write(dir.path().join("a.so"), library.build()).unwrap();
    let (code, out, _) = check(dir.path(), &["a.so"]);
    assert_eq!(code, Some(1));
    assert!(out.contains("\n    because of dlsym\n"));
    assert!(out.contains("\n  assumed: has to work with glibc 2.28 and later"));
    let (code, out, _) = check(dir.path(), &["a.so", "--min-glibc", "2.34"]);
    let result = "a.so (x86_64): no problems found\n";
    assert_eq!((code, &*out), (Some(0), result));
}

// Windows does not allow such names.
#[cfg(unix)]
#[test]
fn names_cannot_control_the_terminal_or_github() {
    let dir = tempfile::tempdir().unwrap();
    let name = "\u{1b}[2J\n::error::a ##[stop-commands]b\u{202e}c\u{e0041}";
    let library = pe::library(&["driver\n::error::d.dll", "driver\u{1b}c.dll"]);
    fs::write(dir.path().join(format!("{name}.dll")), library).unwrap();
    fs::write(dir.path().join(format!("{name}.dylib")), "MZ").unwrap();
    fs::write(dir.path().join(format!("{name}.7z")), "").unwrap();
    fs::write(dir.path().join("b.dll"), pe::library(&[])).unwrap();
    for format in ["text", "github"] {
        let (_, out, err) = check(dir.path(), &["--format", format, "."]);
        let both = out + &err;
        assert!(both.contains(r"\u{1b}[2J\n::error::a"), "{both}");
        assert!(both.contains(r"b\u{202e}c\u{e0041}.dll"), "{both}");
        let bad = |c: char| c.is_control() && c != '\n' || "\u{202e}\u{e0041}".contains(c);
        assert!(!both.contains(bad) && !both.contains("##["), "{both}");
        for note in both.lines().filter(|line| line.starts_with("::")) {
            assert!(
                note.starts_with("::warning title=Crossbin%3A win-"),
                "{note}"
            );
        }
    }
}

#[test]
fn no_format_hides_what_was_not_checked() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("good.dll"), pe::library(&[])).unwrap();
    fs::write(dir.path().join("bad.zip"), "PK").unwrap();
    fs::write(dir.path().join("setup.msi"), "").unwrap();
    let (code, out, err) = check(dir.path(), &["."]);
    assert_eq!(code, Some(2));
    let line = ".: 1 binary, no problems found, 2 files not checked";
    assert_eq!(out.lines().next(), Some(line));
    assert!(err.contains("bad.zip: damaged file") && err.contains("setup.msi"));

    let (code, out, _) = check(dir.path(), &["--format", "json", "."]);
    assert_eq!(code, Some(2));
    let json: serde_json::Value = serde_json::from_str(&out).unwrap();
    let entries = &json["files"];
    let text = |entry: &serde_json::Value, field| entry[field].as_str().map(str::to_owned);
    let formats: Vec<_> = (entries.as_array().unwrap().iter())
        .map(|entry| (text(entry, "path").unwrap(), text(entry, "format")))
        .collect();
    let expected = [
        ("./good.dll", Some("pe")),
        ("./bad.zip", None),
        ("./setup.msi", None),
    ];
    let expected = expected.map(|(path, format)| (path.to_owned(), format.map(str::to_owned)));
    assert_eq!(formats, expected);
    assert_eq!(entries[0]["needs"][0]["windows"], "6.0.6000");
    assert_eq!(entries[2]["needs"], serde_json::json!([]));
    let reason = entries[2]["not_checked"][0].as_str().unwrap();
    assert!(reason.starts_with("unpack it first"), "{reason}");

    let summary = dir.path().join("summary.md");
    let output = Command::new(env!("CARGO_BIN_EXE_crossbin"))
        .args(["check", "--format", "github", "."])
        .current_dir(dir.path())
        .env("GITHUB_STEP_SUMMARY", &summary)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let summary = fs::read_to_string(summary).unwrap();
    assert_eq!(summary.matches("- **not checked**: ./").count(), 2);
}

#[test]
fn scripts_learn_what_the_result_is_based_on() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.dll"), pe::library(&[])).unwrap();
    fs::write(dir.path().join("b.dll"), pe::library(&[])).unwrap();
    fs::write(dir.path().join("c.so"), elf::File::default().build()).unwrap();
    let json = |args: &[&str]| {
        let (_, out, _) = check(dir.path(), &[&["--format", "json"], args].concat());
        serde_json::from_str::<serde_json::Value>(&out).unwrap()
    };
    let all = json(&["a.dll", "b.dll", "c.so"]);
    assert_eq!(all["version"], 1);
    assert_eq!(all["files"].as_array().unwrap().len(), 3);
    let assumed = all["assumed"].as_array().unwrap();
    let has = |i: usize, option| assumed[i].as_str().unwrap().contains(option);
    assert!(has(0, "(--min-windows)") && has(1, "(--min-glibc)"));
    assert_eq!(assumed.len(), 2);

    let nothing = serde_json::json!([]);
    assert_eq!(json(&["a.dll", "--min-windows", "10"])["assumed"], nothing);
    fs::create_dir(dir.path().join("empty")).unwrap();
    assert_eq!(json(&["empty"])["files"], nothing);
}

#[test]
fn directories_without_binaries_are_a_mistake() {
    let dir = tempfile::tempdir().unwrap();
    let (code, out, err) = check(dir.path(), &["."]);
    assert_eq!((code, &*out), (Some(2), ""));
    assert_eq!(err, "crossbin: .: contains no binaries\n");

    // It is not known what is in this one.
    fs::write(dir.path().join("setup.msi"), "").unwrap();
    let (code, _, err) = check(dir.path(), &["."]);
    assert_eq!(code, Some(2));
    let skipped = "crossbin: skipped, unpack these first, for example with 7-Zip: ./setup.msi\n";
    assert_eq!(err, skipped);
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
fn reports_to_github() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("50%_app")).unwrap();
    for name in ["a.dll", "b.dll"] {
        let library = pe::library(&["VCRUNTIME140.dll", "driver.dll"]);
        fs::write(dir.path().join("50%_app").join(name), library).unwrap();
    }
    let summary = dir.path().join("summary.md");
    fs::write(&summary, "From an earlier command\n").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_crossbin"))
        .args(["check", "--format", "github", ".", "50%_app/a.dll"])
        .current_dir(dir.path())
        .env("GITHUB_STEP_SUMMARY", &summary)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let out = String::from_utf8(output.stdout).unwrap();
    assert!(out.starts_with(".: 2 binaries, 2 will not run everywhere\n"));
    let notes: Vec<&str> = out.lines().filter(|line| line.starts_with("::")).collect();
    // One for both files, and one for the file that was named as well.
    assert_eq!(notes.len(), 4, "{notes:?}");
    assert!(notes[0].starts_with("::error title=Crossbin%3A win-vc-runtime::needs vcruntime140"));
    assert!(notes[0].contains("%0Ain 50%25_app/a.dll, 50%25_app/b.dll%0Ahelp: "));
    assert!(notes[1].starts_with("::warning title=Crossbin%3A win-unknown-dll::"));

    let summary = fs::read_to_string(summary).unwrap();
    assert!(summary.starts_with("From an earlier command\n### Crossbin\n"));
    assert!(
        summary.contains("<br>in 50%\\_app/a.dll, 50%\\_app/b.dll\n"),
        "{summary}"
    );
}

#[test]
fn reports_to_gitlab() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("dist")).unwrap();
    for name in ["a.dll", "b.dll"] {
        let library = pe::library(&["VCRUNTIME140.dll", "driver.dll"]);
        fs::write(dir.path().join("dist").join(name), library).unwrap();
    }
    let args = ["--format", "gitlab", "--output", "report.json", "./dist"];
    let (code, out, _) = check(dir.path(), &args);
    assert_eq!(code, Some(1));
    assert!(out.starts_with("./dist: 2 binaries, 2 will not run everywhere\n"));
    let report = fs::read(dir.path().join("report.json")).unwrap();
    let report: serde_json::Value = serde_json::from_slice(&report).unwrap();
    let issues = report.as_array().unwrap();
    assert_eq!(issues.len(), 4);
    assert_eq!(issues[0]["check_name"], "win-vc-runtime");
    assert_eq!(issues[0]["severity"], "critical");
    assert_eq!(issues[0]["location"]["path"], "dist/a.dll");
    assert_eq!(issues[0]["location"]["lines"]["begin"], 1);
    let fingerprint = |issue: &serde_json::Value| issue["fingerprint"].to_string();
    let different: BTreeSet<_> = issues.iter().map(fingerprint).collect();
    assert_eq!(different.len(), 4);
    // It has to stay the same in later versions, or GitLab reports old
    // problems as new.
    assert_eq!(issues[0]["fingerprint"], "549b59e937485973");

    // Nothing found is an empty list, not an empty file.
    let args = ["--format", "gitlab", "dist", "--ignore", "win-vc-runtime"];
    let (code, out, _) = check(
        dir.path(),
        &[&args[..], &["--ignore", "win-unknown-dll"]].concat(),
    );
    assert_eq!((code, &*out), (Some(0), "[]\n"));
}

#[test]
fn recognises_problems_in_the_next_release() {
    let dir = tempfile::tempdir().unwrap();
    let fingerprints = |version: &str, libraries: &[&str]| -> BTreeSet<String> {
        let dist = dir.path().join("dist");
        fs::create_dir_all(dist.join(format!("tool-{version}"))).unwrap();
        let program = dist.join(format!("tool-{version}/tool.dll"));
        fs::write(program, pe::library(libraries)).unwrap();
        let (_, issues, _) = check(dir.path(), &["--format", "gitlab", "dist"]);
        fs::remove_dir_all(dist).unwrap();
        let issues: serde_json::Value = serde_json::from_str(&issues).unwrap();
        let issues = issues.as_array().unwrap().iter();
        issues.map(|i| i["fingerprint"].to_string()).collect()
    };
    let old = fingerprints("1.0.0", &["foo-1.2.dll", "bar.dll"]);
    assert_eq!(old, fingerprints("1.1.0", &["foo-1.3.dll", "bar.dll"]));
    let other = fingerprints("1.1.0", &["foo-1.3.dll", "baz.dll"]);
    assert_eq!(old.intersection(&other).count(), 1);
    // Problems that only differ in a version are still two.
    let both = fingerprints("1.0.0", &["foo-1.2.dll", "foo-1.3.dll"]);
    assert_eq!(both.len(), 2);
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
    for line in list.lines() {
        let (rule, summary) = line.split_once(": ").unwrap();
        assert!(summary.starts_with("The ") && summary.len() > 40, "{line}");
        let (code, text) = explain(&[rule]);
        assert_eq!(code, Some(0));
        let text = text.strip_prefix(&format!("{rule}\n\n")).unwrap();
        assert!(!text.trim().is_empty());
        assert!(!text.contains("\n## "), "{text}");
    }
    assert_eq!(explain(&["win-nonsense"]), (Some(2), String::new()));
}

#[cfg(not(target_os = "linux"))]
#[test]
fn says_that_only_linux_can_run_programs() {
    for args in [&["run", "a.exe", "--help"][..], &["doctor"], &["stop"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_crossbin"))
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let err = String::from_utf8(output.stderr).unwrap();
        assert!(err.starts_with("crossbin: only Crossbin for Linux can run"));
    }
}
