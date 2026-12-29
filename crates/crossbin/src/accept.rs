// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Problems that a project knows and accepts, each with a reason.

use std::{
    borrow::Cow,
    fmt, iter,
    path::{Component, Path, PathBuf},
};

use crossbin_check::{Report, Severity};
use serde::{Deserialize, Deserializer, Serialize, de};

use crate::{config::Config, known_rule, report};

/// Problems that the project knows and accepts.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Exception {
    #[serde(deserialize_with = "rule")]
    pub rule: String,
    /// Patterns for files, directories and packages. Without them, all count.
    #[serde(default)]
    files: Vec<String>,
    /// A pattern for the library that the message names.
    library: Option<String>,
    #[serde(deserialize_with = "reason")]
    pub reason: String,
}

impl Exception {
    /// Whether it is about this file, by its path inside of what is checked.
    pub fn covers(&self, path: &Path) -> bool {
        let path: Vec<_> = (path.components())
            .filter(|part| matches!(part, Component::Normal(_)))
            .map(|part| part.as_os_str().to_string_lossy())
            .collect();
        let is_match = |pattern: &String| {
            // A name counts at any depth, and with everything in it.
            let parts = pattern.split('/').filter(|part| !part.is_empty());
            let parts: Vec<&str> = iter::once("**").chain(parts).chain(["**"]).collect();
            let is_same = |pattern: &&str, name: &Cow<'_, str>| is_like(pattern, name);
            wildcard(&parts, &path, |part| *part == "**", is_same)
        };
        self.files.is_empty() || self.files.iter().any(is_match)
    }

    /// Whether it accepts this problem of a file that it covers.
    pub fn accepts(&self, rule: &str, message: &str) -> bool {
        let names = |library: &String| {
            let library = library.to_lowercase();
            let is_end = |c: char| c.is_ascii_punctuation() && c != '_' && c != '+';
            message.split_whitespace().any(|word| {
                let word = word.trim_matches(is_end).to_lowercase();
                let file = word.rsplit('/').next().unwrap_or_default();
                is_like(&library, &word) || is_like(&library, file)
            })
        };
        self.rule == rule && self.library.as_ref().is_none_or(names)
    }
}

impl fmt::Display for Exception {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.rule)?;
        match &self.library {
            Some(library) => write!(f, " for {library}"),
            None => Ok(()),
        }
    }
}

/// Compares a name with a pattern, in which `*` stands for any text.
fn is_like(pattern: &str, name: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let name: Vec<char> = name.chars().collect();
    wildcard(&pattern, &name, |c| *c == '*', |a, b| a == b)
}

/// Whether the parts of a pattern stand for these items, in this order. A part that
/// `is_any` stands for any number of them. It is enough to go back to the last one of
/// these, so the time does not explode.
fn wildcard<P, T>(
    pattern: &[P],
    items: &[T],
    is_any: impl Fn(&P) -> bool,
    is_same: impl Fn(&P, &T) -> bool,
) -> bool {
    let (mut part, mut item) = (0, 0);
    let mut last_any = None;
    while let Some(current) = items.get(item) {
        match pattern.get(part) {
            Some(any) if is_any(any) => {
                last_any = Some((part, item));
                part += 1;
            }
            Some(same) if is_same(same, current) => {
                part += 1;
                item += 1;
            }
            _ => {
                let Some((any, start)) = last_any else {
                    return false;
                };
                last_any = Some((any, start + 1));
                part = any + 1;
                item = start + 1;
            }
        }
    }
    pattern.iter().skip(part).all(is_any)
}

/// A problem that is not reported as one, because of an exception.
#[derive(Debug, Serialize)]
pub struct Accepted {
    pub path: PathBuf,
    pub severity: Severity,
    pub rule: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arch: Option<String>,
    pub message: String,
    pub reason: String,
    /// The number of the exception, and what it says.
    #[serde(skip)]
    pub exception: (usize, String),
}

/// The exceptions of a project, and which of them were needed.
pub struct Exceptions<'a> {
    config: &'a Config,
    needed: Vec<bool>,
}

impl<'a> Exceptions<'a> {
    pub fn new(config: &'a Config) -> Self {
        Self {
            config,
            needed: vec![false; config.accept.len()],
        }
    }

    /// Takes the problem if an exception accepts it. `root` is what is checked.
    pub fn accept(
        &mut self,
        root: &Path,
        path: &Path,
        (severity, rule, message): (Severity, &str, &str),
        arch: Option<&String>,
    ) -> Option<Accepted> {
        if severity == Severity::Info {
            return None;
        }
        let path_inside = inside(root, path);
        let mut all = self.config.accept.iter().zip(&mut self.needed).enumerate();
        let (number, (exception, needed)) =
            all.find(|(_, (e, _))| e.accepts(rule, message) && e.covers(path_inside))?;
        *needed = true;
        Some(Accepted {
            path: path.to_owned(),
            severity,
            rule: rule.to_owned(),
            arch: arch.cloned(),
            message: message.to_owned(),
            reason: exception.reason.clone(),
            exception: (number, exception.to_string()),
        })
    }

    /// Names the exceptions that nothing needed. Otherwise the list only gets longer,
    /// and hides a problem that comes back years later.
    pub fn name_unneeded<'r>(&self, files: impl Iterator<Item = (&'r Path, &'r Report)> + Clone) {
        if files.clone().next().is_none() {
            return;
        }
        let file = self.config.path.as_deref().unwrap_or(Path::new(""));
        for (exception, _) in (self.config.accept.iter().zip(&self.needed)).filter(|e| !e.1) {
            let mut files = files.clone();
            let why = if files.any(|(root, report)| exception.covers(inside(root, &report.path))) {
                "its files do not have this problem"
            } else {
                "there are no such files here"
            };
            let text = format!(
                "{}: the exception for {exception} is not needed: {why}",
                file.display()
            );
            eprintln!("crossbin: {}", report::visible(&text));
        }
    }
}

/// The path from what is checked on, with its name.
fn inside<'a>(root: &Path, path: &'a Path) -> &'a Path {
    let parent = root.parent().unwrap_or(root);
    path.strip_prefix(parent).unwrap_or(path)
}

fn rule<'de, D: Deserializer<'de>>(value: D) -> Result<String, D::Error> {
    let name = String::deserialize(value)?;
    known_rule(&name).map_err(|e| de::Error::custom(format!("{name}: {e}")))
}

/// Whoever reads the file later wants to know whether it still applies.
fn reason<'de, D: Deserializer<'de>>(value: D) -> Result<String, D::Error> {
    let reason = String::deserialize(value)?;
    if reason.trim().is_empty() {
        return Err(de::Error::custom("the reason is empty"));
    }
    Ok(reason)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exception(files: &[&str], library: Option<&str>) -> Exception {
        Exception {
            rule: "win-unknown-dll".to_owned(),
            files: files.iter().map(|&file| file.to_owned()).collect(),
            library: library.map(str::to_owned),
            reason: "test".to_owned(),
        }
    }

    #[test]
    fn covers_files_by_patterns() {
        let path = Path::new("dist/tool-1.0-x64.zip/tool-1.0/bin/tool.exe");
        let covers = |pattern| exception(&[pattern], None).covers(path);
        for pattern in [
            "tool.exe",
            "*.exe",
            "bin/*.exe",
            "bin",
            "tool-*-x64.zip",
            "tool-*-x64.zip/*/bin/",
            "dist/**/tool.exe",
            "**",
        ] {
            assert!(covers(pattern), "{pattern}");
        }
        for pattern in [
            "tool",
            "*.dll",
            "dist/tool.exe",
            "lib/*.exe",
            "tool-*-x86.zip",
            "bin/tool.exe/*.dll",
            "Tool.exe",
        ] {
            assert!(!covers(pattern), "{pattern}");
        }
        assert!(exception(&[], None).covers(path));
        assert!(exception(&["other", "bin"], None).covers(path));
    }

    #[test]
    fn long_patterns_take_no_time() {
        let pattern = "a*".repeat(50) + "b";
        assert!(!is_like(&pattern, &"a".repeat(5000)));
    }

    #[test]
    fn accepts_only_the_library_it_names() {
        let accepts = |library, message| {
            let exception = exception(&[], Some(library));
            exception.accepts("win-unknown-dll", message)
        };
        let message = "needs vulkan-1.dll: neither next to the binary nor known";
        assert!(accepts("vulkan-1.dll", message));
        assert!(accepts("Vulkan-*.dll", message));
        assert!(!accepts("vulkan", message));
        assert!(!accepts("an-1.dll", message));
        assert!(accepts(
            "libfoo.so.1",
            "needs X_1 of libfoo.so.1, which the one"
        ));
        assert!(!accepts(
            "libfoo.so",
            "needs X_1 of libfoo.so.1, which the one"
        ));
        assert!(accepts(
            "libstdc++.so.6",
            "needs GLIBCXX_3.4.29 from libstdc++.so.6 of GCC"
        ));
        assert!(accepts(
            "a.dylib",
            "needs @rpath/a.dylib: not found in any rpath"
        ));
        assert!(accepts(
            "kernel32.dll",
            "GetFoo (kernel32.dll) is documented for"
        ));
        assert!(!exception(&[], None).accepts("win-vc-runtime", message));
    }
}
