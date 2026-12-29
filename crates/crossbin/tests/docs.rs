// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Keeps the documentation in step with the program.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(path: &str) -> String {
    fs::read_to_string(root().join(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
}

/// The part of the reference below this heading.
fn section(heading: &str) -> String {
    let text = read("docs/reference.md");
    let start = text.find(&format!("\n## {heading}\n")).expect(heading) + 1;
    let length = text[start + 1..]
        .find("\n## ")
        .unwrap_or(text.len() - start - 1);
    text[start..start + 1 + length].to_owned()
}

/// All words in `text` that start with `prefix`.
fn words(text: &str, prefix: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .filter(|word| word.starts_with(prefix) && !word.trim_matches('-').is_empty())
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_reference_has_every_option() {
    let mut commands = vec!["check", "compare", "explain"];
    if cfg!(target_os = "linux") {
        commands.extend(["run", "doctor", "stop"]);
    }
    for command in commands {
        let output = Command::new(env!("CARGO_BIN_EXE_crossbin"))
            .args([command, "--help"])
            .output()
            .unwrap();
        let help = String::from_utf8(output.stdout).unwrap();
        // The examples also have options of other programs.
        let help = help.split("\nExamples:").next().unwrap();
        let mut options = words(help, "--");
        options.remove("--help");
        let documented: BTreeSet<_> = section(&format!("`crossbin {command}`"))
            .lines()
            .filter(|line| line.starts_with("| `--"))
            .flat_map(|line| words(line.split(" | ").next().unwrap(), "--"))
            .collect();
        assert_eq!(documented, options, "crossbin {command}");
    }
}

#[test]
fn the_example_of_the_settings_works() {
    let section = section("`crossbin.toml`");
    let example = section.split("```toml\n").nth(1).unwrap();
    let example = example.split("```").next().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("crossbin.toml"), example).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_crossbin"))
        .args(["check", "."])
        .current_dir(dir.path())
        .output()
        .unwrap();
    let errors = String::from_utf8(output.stderr).unwrap();
    assert_eq!(errors, "crossbin: .: contains no binaries\n");
}

#[test]
fn the_reference_has_every_setting() {
    let section = section("`crossbin.toml`");
    let dir = tempfile::tempdir().unwrap();
    for (start, prefix) in [("", ""), ("[[accept]]\n", "accept.")] {
        // The message about a name that does not exist lists all others.
        let config = format!("{start}none = 1\n");
        fs::write(dir.path().join("crossbin.toml"), config).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_crossbin"))
            .args(["check", "."])
            .current_dir(dir.path())
            .output()
            .unwrap();
        let errors = String::from_utf8(output.stderr).unwrap();
        let names: Vec<_> = errors.split('`').skip(3).step_by(2).collect();
        assert!(names.len() > 1, "{errors}");
        for name in names {
            let name = format!("`{prefix}{name}`").replace("`accept`", "`[[accept]]`");
            assert!(section.contains(&name), "{name} is missing");
        }
    }
}

#[test]
fn the_ebuild_asks_for_the_same_rust() {
    let manifest = read("Cargo.toml");
    let line = |line: &&str| line.starts_with("rust-version = ");
    let version = manifest.lines().find(line).unwrap();
    let version = version.split('"').nth(1).unwrap();
    let ebuild = read("packaging/gentoo/crossbin-9999.ebuild");
    assert!(ebuild.contains(&format!("RUST_MIN_VER=\"{version}.0\"")));
}

#[test]
fn every_rule_is_explained() {
    let mut rules = BTreeSet::new();
    for system in ["windows", "macos", "linux"] {
        let code = read(&format!("crates/crossbin-check/src/{system}.rs"));
        let quoted = code.split('"').skip(1).step_by(2);
        rules.extend(
            quoted
                .filter(|text| {
                    ["win-", "mac-", "linux-"]
                        .iter()
                        .any(|p| text.starts_with(p))
                })
                .map(str::to_owned),
        );
    }
    assert!(rules.len() > 10, "{rules:?}");
    let explained: BTreeSet<_> = crossbin_check::rules().map(str::to_owned).collect();
    assert_eq!(explained, rules);
    let documented: BTreeSet<_> = section("Rules")
        .lines()
        .filter_map(|line| Some(line.strip_prefix("| [`")?.split_once('`')?.0.to_owned()))
        .collect();
    assert_eq!(documented, rules);
}

#[test]
fn the_reference_has_every_input_of_the_action() {
    let action = read("action.yml");
    let inputs = action.split("\ninputs:\n").nth(1).unwrap();
    let inputs: BTreeSet<_> = (inputs.lines().take_while(|line| line.starts_with(' ')))
        .filter_map(|line| line.strip_prefix("  ")?.strip_suffix(':'))
        .filter(|name| !name.starts_with(' '))
        .collect();
    let section = section("GitHub action");
    let documented = (section.lines())
        .filter_map(|line| Some(line.strip_prefix("| `")?.split_once('`')?.0))
        .collect();
    assert_eq!(inputs, documented);
}

/// Readers copy these lines, so they have to name a version with that feature.
#[test]
fn examples_have_the_current_version() {
    let mut examples = 0;
    for file in [
        "README.md",
        "ci/gitlab.yml",
        "docs/guide.md",
        "docs/reference.md",
    ] {
        let text = read(file);
        for before in [
            "eseifert/crossbin@v",
            "eseifert/crossbin/v",
            "CROSSBIN_VERSION: \"",
            "ghcr.io/eseifert/crossbin:",
        ] {
            for version in text.split(before).skip(1) {
                let version = version.split(|c: char| !c.is_ascii_digit() && c != '.');
                let version = version.map(|v| v.trim_end_matches('.')).next();
                assert_eq!(version, Some(env!("CARGO_PKG_VERSION")), "{file}: {before}");
                examples += 1;
            }
        }
    }
    assert!(examples > 6, "{examples}");
}

/// Agents only find a skill whose name is that of its directory, and they do
/// what it says without a chance to ask.
#[test]
fn the_skill_is_valid() {
    let name = "check-release-binaries";
    let skill = read(&format!("skills/{name}/SKILL.md"));
    let field = |key: &str| {
        let line = skill.lines().find_map(|line| line.strip_prefix(key));
        line.expect(key).trim()
    };
    let ["", _, body] = skill.splitn(3, "---\n").collect::<Vec<_>>()[..] else {
        panic!("no header");
    };
    assert_eq!(field("name:"), name);
    assert!(field("description:").len() <= 1024);
    // A colon would start another field.
    assert!(!field("description:").contains(": "));

    let reference = read("docs/reference.md");
    for option in words(body, "--") {
        let others = ["--target", "--version"];
        let known = reference.contains(&format!("`{option}")) || others.contains(&&*option);
        assert!(known, "{option}");
    }
    let known: Vec<_> = crossbin_check::rules().collect();
    for system in ["win-", "mac-", "linux-"] {
        for rule in words(body, system) {
            assert!(known.contains(&&*rule), "{rule}");
        }
    }
}

/// The anchor that GitHub gives a heading.
fn anchor(heading: &str) -> String {
    heading
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || [' ', '-', '_'].contains(c))
        .map(|c| if c == ' ' { '-' } else { c })
        .collect()
}

#[test]
fn links_within_the_project_lead_somewhere() {
    // Readers of crates.io need the full address.
    const HOME: &str = "https://github.com/eseifert/crossbin/blob/main/";
    let mut links = 0;
    for file in [
        "README.md",
        "CONTRIBUTING.md",
        "docs/accuracy.md",
        "docs/guide.md",
        "docs/reference.md",
        "crates/crossbin-check/README.md",
        "crates/crossbin-check/RULES.md",
        "crates/crossbin-run/README.md",
    ] {
        let text = read(file);
        for link in text.split("](").skip(1) {
            let link = link.split(')').next().unwrap();
            let (path, target) = link.split_once('#').unwrap_or((link, ""));
            let path = if let Some(path) = path.strip_prefix(HOME) {
                root().join(path)
            } else if path.contains("://") {
                continue;
            } else {
                assert!(!file.ends_with("README.md"), "{file}: {link} is relative");
                match path {
                    "" => root().join(file),
                    path => root().join(file).parent().unwrap().join(path),
                }
            };
            links += 1;
            assert!(path.is_file(), "{file}: {link}");
            if !target.is_empty() {
                let text = fs::read_to_string(&path).unwrap();
                let mut headings = text
                    .lines()
                    .filter(|line| line.starts_with('#'))
                    .map(|line| anchor(line.trim_start_matches('#').trim()));
                assert!(headings.any(|heading| heading == target), "{file}: {link}");
            }
        }
    }
    assert!(links > 30, "{links}");
}
