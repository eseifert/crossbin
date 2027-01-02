// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Reports in the format SARIF 2.1.0, which GitHub and other programs read:
//! <https://docs.oasis-open.org/sarif/sarif/v2.1.0/sarif-v2.1.0.html>.

use std::{collections::BTreeSet, fmt::Write, path::Path};

use crossbin_check::{Finding, Severity, explain};
use serde::Serialize;
use serde_json::{Value, json};

use super::{Checked, Fingerprints, audience, gaps, missing_identity, visible};
use crate::{accept::Accepted, contains::Missing};

const SCHEMA: &str =
    "https://docs.oasis-open.org/sarif/sarif/v2.1.0/errata01/os/schemas/sarif-schema-2.1.0.json";

/// The documentation of this version.
const HOME: &str = concat!(
    "https://github.com/eseifert/crossbin/blob/v",
    env!("CARGO_PKG_VERSION"),
);

/// The rule of a system for which there is nothing. All others belong to files.
const CONTAINS: &str = "contains";

/// A struct, because the standard wants the version before the long part.
#[derive(Serialize)]
struct Log {
    #[serde(rename = "$schema")]
    schema: &'static str,
    version: &'static str,
    runs: [Value; 1],
}

/// There is no `automationDetails`, because GitHub's action then ignores the category
/// that the workflow gives it.
pub fn sarif(checked: &[Checked], missing: &Missing) -> serde_json::Result<String> {
    let mut results = Vec::new();
    let mut rules = Rules::default();
    let mut fingerprints = Fingerprints::default();
    // GitHub refuses the whole report if a result has no file.
    let path = checked.first().map_or(Path::new("."), |c| &c.path);
    for (system, message) in missing.systems.iter().zip(missing.messages()) {
        results.push(json!({
            "ruleId": CONTAINS,
            "ruleIndex": rules.index(CONTAINS),
            "level": "error",
            "message": {"text": text(&format!("{message}."))},
            "locations": [location(path)],
            "partialFingerprints": partial(fingerprints.next(&missing_identity(system))),
            "suppressions": [],
        }));
    }
    let mut add = |path: &Path, finding: &Finding, suppressions: Value| {
        let level = match finding.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => return,
        };
        let mut result = json!({
            "ruleId": finding.rule,
            "ruleIndex": rules.index(finding.rule),
            "level": level,
            "message": {"text": text(&message(path, finding))},
            "locations": [location(path)],
            "partialFingerprints": partial(fingerprints.next(&finding.identity(path))),
            // Either all results have this field or none.
            "suppressions": suppressions,
        });
        // `fixes` can only hold changes to a file.
        if let Some(fix) = &finding.fix {
            result["properties"] = json!({"fix": fix});
        }
        results.push(result);
    };
    for checked in checked {
        for report in &checked.reports {
            for finding in &report.findings {
                add(&report.path, finding, json!([]));
            }
        }
        // Without these, a problem would look solved once a project accepts it.
        for accepted in checked.accepted() {
            let suppression = json!({
                "kind": "external",
                "status": "accepted",
                "justification": visible(accepted.reason.trim()),
            });
            add(&accepted.path, &finding(accepted), json!([suppression]));
        }
    }
    let is_complete = !checked.iter().any(Checked::is_incomplete);
    let mut invocation = json!({
        "executionSuccessful": is_complete,
        "toolConfigurationNotifications": settings(checked),
        "toolExecutionNotifications": not_checked(checked),
    });
    if !is_complete {
        invocation["exitCode"] = json!(2);
    }
    let log = Log {
        schema: SCHEMA,
        version: "2.1.0",
        runs: [json!({
            "tool": {"driver": {
                "name": "Crossbin",
                "semanticVersion": env!("CARGO_PKG_VERSION"),
                "informationUri": "https://crossbin.org",
                "rules": rules.describe(),
            }},
            "invocations": [invocation],
            "results": results,
        })],
    };
    Ok(serde_json::to_string_pretty(&log)? + "\n")
}

/// The problem as it was, without advice, which nobody needs any more.
fn finding(accepted: &Accepted) -> Finding {
    Finding {
        rule: accepted.rule,
        severity: accepted.severity,
        arch: accepted.arch.clone(),
        message: accepted.message.clone(),
        functions: Vec::new(),
        help: None,
        fix: None,
    }
}

/// Readers use the first sentence as a title, so it names the file.
fn message(path: &Path, finding: &Finding) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    let arch = finding.arch.as_ref();
    let arch = arch.map_or_else(String::new, |arch| format!(" [{arch}]"));
    let mut out = format!("{}{arch} {}.", name.to_string_lossy(), finding.message);
    if let Some(help) = finding.help {
        let _ = write!(out, "\n\nHelp: {help}");
    }
    if let Some(fix) = &finding.fix {
        let _ = write!(out, "\n\nFix{}: {}\n{}", audience(fix), fix.how, fix.line);
    }
    out
}

/// A message of SARIF. Names of files and libraries must not become placeholders or
/// links.
fn text(text: &str) -> String {
    let lines: Vec<String> = text.split('\n').map(visible).collect();
    let text = lines.join("\n").replace("](", "]\\(");
    text.replace('{', "{{").replace('}', "}}")
}

/// The name of the package is a part of the address, as GitHub shows nothing else. It
/// has no line, which the standard forbids for binaries.
fn location(path: &Path) -> Value {
    json!({"physicalLocation": {"artifactLocation": {"uri": uri(path)}}})
}

fn uri(path: &Path) -> String {
    let path = path.to_string_lossy();
    let path = if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path.into_owned()
    };
    // `C:tool.exe` is not absolute, and any name can have a letter and a colon.
    let has_drive = cfg!(windows) && path.as_bytes().get(1..3) == Some(b":/");
    let mut out = String::new();
    let mut rest = path.as_str();
    if has_drive {
        // `C:` is the only colon that stays.
        out = format!("file:///{}", &path[..2]);
        rest = &path[2..];
    } else if path.starts_with('/') {
        out.push_str("file://");
    } else {
        while let Some(shorter) = rest.strip_prefix("./") {
            rest = shorter.trim_start_matches('/');
        }
    }
    for byte in rest.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            out.push(char::from(byte));
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

/// GitHub only looks at this name. What follows the colon distinguishes problems that
/// are otherwise the same.
fn partial((fingerprint, count): (String, usize)) -> Value {
    json!({"primaryLocationLineHash": format!("{fingerprint}:{count}")})
}

/// The rules of the results, in the order in which they appear.
#[derive(Default)]
struct Rules(Vec<&'static str>);

impl Rules {
    fn index(&mut self, rule: &'static str) -> usize {
        let index = self.0.iter().position(|known| *known == rule);
        index.unwrap_or_else(|| {
            self.0.push(rule);
            self.0.len() - 1
        })
    }

    fn describe(&self) -> Vec<Value> {
        self.0.iter().map(|rule| describe(rule)).collect()
    }
}

fn describe(rule: &str) -> Value {
    let (short, full, help, address) = if let Some(text) = explain(rule) {
        let address = format!("{HOME}/crates/crossbin-check/RULES.md");
        // The severity comes first. It is in the results, as it can differ.
        let ends = [".* ", ". "].iter();
        let ends = ends.filter_map(|end| Some(text.find(end)? + end.len()));
        let full = &text[ends.min().unwrap_or_default()..];
        let full = full.split("\n\n").next().unwrap_or_default();
        let help = text.replace("](#", &format!("]({address}#"));
        (crate::summary(rule) + ".", full, help, address + "#" + rule)
    } else {
        let short = "The files contain nothing for a system that the project asks for.";
        let help = "Publish files for this system, too, or take it out of `contains` in \
                    `crossbin.toml` or the option `--contains`.";
        let address = format!("{HOME}/docs/reference.md#complete-releases");
        (short.to_owned(), short, help.to_owned(), address)
    };
    json!({
        "id": rule,
        "shortDescription": {"text": short},
        "fullDescription": {"text": full},
        "help": {"text": help, "markdown": help},
        "helpUri": address,
    })
}

fn note(level: &str, message: &str) -> Value {
    json!({"level": level, "message": {"text": text(message)}})
}

/// What the check took for granted.
fn settings(checked: &[Checked]) -> Vec<Value> {
    let assumed: BTreeSet<&String> = checked.iter().flat_map(|c| &c.assumed).collect();
    let note = |text: &&String| note("note", &format!("assumed: {text}"));
    assumed.iter().map(note).collect()
}

/// Without these, a report without problems would look better than it is.
fn not_checked(checked: &[Checked]) -> Vec<Value> {
    let mut notes = Vec::new();
    let mut add = |level, path: &Path, reason: &str| {
        let mut note = note(level, &format!("{}: {reason}", path.display()));
        note["locations"] = json!([location(path)]);
        notes.push(note);
    };
    for checked in checked {
        for (path, e) in &checked.failures {
            add("error", path, &e.to_string());
        }
        for path in &checked.unopened {
            let reason = crossbin_check::Error::Unopened.to_string();
            add("warning", path, &reason);
        }
        if checked.reports.is_empty() && checked.not_checked().next().is_none() {
            add("error", &checked.path, "contains no binaries");
        }
        for gap in gaps(&checked.reports) {
            add("note", &checked.path, &format!("not checked: {gap}"));
        }
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GitHub and GitLab cut or refuse longer texts.
    #[test]
    fn describes_every_rule() {
        for rule in crossbin_check::rules().chain([CONTAINS]) {
            let text = describe(rule);
            let length = |name: &str| text[name]["text"].as_str().unwrap().chars().count();
            assert!((40..=255).contains(&length("shortDescription")), "{rule}");
            assert!((40..=1024).contains(&length("fullDescription")), "{rule}");
            let full = text["fullDescription"]["text"].as_str().unwrap();
            assert!(full.starts_with("The "), "{rule}: {full}");
            // These only work on the page with all rules.
            assert!(!text["help"]["text"].as_str().unwrap().contains("](#"));
        }
    }

    #[test]
    fn writes_addresses() {
        let uri = |path: &str| uri(Path::new(path));
        assert_eq!(uri("./dist/a+b.exe"), "dist/a%2Bb.exe");
        // The beginning must not look like `https:`.
        assert_eq!(uri("a:b/c"), "a%3Ab/c");
        if cfg!(windows) {
            assert_eq!(uri(r"C:\dist\a b.exe"), "file:///C:/dist/a%20b.exe");
        } else {
            assert_eq!(uri("/dist/a b.exe"), "file:///dist/a%20b.exe");
            assert_eq!(uri(r"dist/a\b"), "dist/a%5Cb");
        }
    }

    #[test]
    fn names_stay_text() {
        assert_eq!(text("{0} [a](b) \u{1b}\nc"), "{{0}} [a]\\(b) \\u{{1b}}\nc");
    }
}
