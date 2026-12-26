// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The explanations of the rules.

const TEXT: &str = include_str!("../RULES.md");

/// The names of all rules.
pub fn rules() -> impl Iterator<Item = &'static str> {
    sections().map(|(rule, _)| rule)
}

/// Explains what a rule finds and how to solve the problem, in Markdown.
///
/// ```
/// let text = crossbin_check::explain("mac-unsigned").unwrap();
/// assert!(text.contains("rcodesign"));
/// ```
pub fn explain(rule: &str) -> Option<&'static str> {
    sections()
        .find(|(name, _)| *name == rule)
        .map(|(_, text)| text)
}

fn sections() -> impl Iterator<Item = (&'static str, &'static str)> {
    TEXT.split("\n## `").skip(1).filter_map(|section| {
        let (rule, text) = section.split_once('`')?;
        Some((rule, text.trim()))
    })
}
