// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Turns the results of `crossbin check` into text for people and CI systems.

mod sarif;

use std::{
    cmp::Reverse,
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use crossbin_check::{
    Change, Comparison, Error, Finding, Fix, Gap, Needs, Pair, Report, Role, Severity,
};
use serde::Serialize;
use serde_json::json;

use crate::{
    accept::Accepted,
    contains::{Missing, System},
};

pub use sarif::sarif;

/// What was found in one of the paths on the command line.
pub struct Checked {
    pub path: PathBuf,
    pub reports: Vec<Report>,
    /// Problems that the project knows. They are not in the reports.
    pub accepted: Vec<Accepted>,
    /// Whether to leave them out.
    pub omit_accepted: bool,
    /// What the check took for granted, because the user did not say.
    pub assumed: Vec<String>,
    /// What could not be checked, and why.
    pub failures: Vec<(PathBuf, Error)>,
    /// Packages of other kinds.
    pub unopened: Vec<PathBuf>,
}

impl Checked {
    /// Those to list.
    fn accepted(&self) -> &[Accepted] {
        match self.omit_accepted {
            true => &[],
            false => &self.accepted,
        }
    }

    /// Whether the user has to look into it, because something is damaged or missing.
    pub fn is_incomplete(&self) -> bool {
        self.reports.is_empty() || !self.failures.is_empty()
    }

    /// The files that were not checked, and why.
    pub fn not_checked(&self) -> impl Iterator<Item = (&Path, String)> {
        let failures = self.failures.iter().map(|(path, e)| (&**path, e));
        let unopened = self.unopened.iter().map(|path| (&**path, &Error::Unopened));
        let all = failures.chain(unopened);
        all.map(|(path, reason)| (path, reason.to_string()))
    }
}

pub fn text(checked: &[Checked], missing: &Missing) -> String {
    let missing = missing.messages().map(|text| format!("error: {text}"));
    let lines = checked.iter().flat_map(text_of).chain(missing);
    lines.map(|line| visible(&line) + "\n").collect()
}

/// Shows characters that control a terminal, end a line or hide text. The name of
/// a file or library in a hostile package can contain them.
pub fn visible(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        // Zero width, line ends, changes of direction, and invisible copies of ASCII.
        let hidden = matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' |
            '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{e0000}'..='\u{e0fff}');
        if c.is_control() || hidden {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    // The log of GitHub Actions takes this for a command, wherever it is in a line.
    out.replace("##[", "#\\#[")
}

fn text_of(checked: &Checked) -> Vec<String> {
    // Shorter, if there is nothing else that it could be confused with.
    let is_alone =
        |report: &Report| report.path == checked.path || checked.not_checked().next().is_none();
    let mut is_short = false;
    let mut lines = vec![match checked.reports.as_slice() {
        [] => return Vec::new(),
        [report] if is_alone(report) => {
            is_short = true;
            let arches = report.identity.arches.join(", ");
            let verdict = match worst(report) {
                Some(Severity::Error) => "will not run everywhere",
                Some(Severity::Warning) => "may not run everywhere",
                _ if !checked.accepted.is_empty() => "only accepted problems",
                _ => "no problems found",
            };
            let more = not_checked(checked.not_checked().count());
            format!("{} ({arches}): {verdict}{more}", report.path.display())
        }
        _ => headline(checked),
    }];
    let mut advice = Advice::default();
    for problem in problems(checked) {
        lines.push(format!(
            "  {}: {} ({})",
            problem.kind(),
            problem.finding.message,
            problem.finding.rule
        ));
        if !is_short {
            lines.push(format!("    in {}", problem.places(str::to_owned)));
            let programs = problem.needed_by(str::to_owned);
            lines.extend(programs.map(|programs| format!("    needed by {programs}")));
        }
        if let Some(functions) = problem.functions() {
            lines.push(format!("    because of {functions}"));
        }
        for (help, fix) in advice.unsaid(&problem) {
            lines.extend(help.map(|help| format!("    help: {help}")));
            if let Some(fix) = fix {
                lines.push(format!("    fix{}: {}", audience(fix), fix.how));
                lines.push(format!("      {}", fix.line));
            }
        }
    }
    lines.extend(accepted(checked.accepted(), &checked.path, str::to_owned));
    lines.extend(
        checked
            .assumed
            .iter()
            .map(|text| format!("  assumed: {text}")),
    );
    lines.extend(gaps(&checked.reports).map(|gap| format!("  not checked: {gap}")));
    lines
}

/// A line for each exception that was needed, so that nobody takes what it hides for
/// a good result.
fn accepted<'a>(
    accepted: &'a [Accepted],
    root: &'a Path,
    escape: impl Fn(&str) -> String + 'a,
) -> impl Iterator<Item = String> + 'a {
    let mut groups: BTreeMap<_, BTreeSet<&Path>> = BTreeMap::new();
    for problem in accepted {
        let group = groups.entry((&problem.exception, &problem.reason));
        group.or_default().insert(&problem.path);
    }
    groups.into_iter().map(move |(((_, rule), reason), files)| {
        let files = names(files.into_iter(), root, &escape);
        let (rule, reason) = (escape(rule), escape(reason.trim()));
        format!("  accepted: {rule} in {files}: {reason}")
    })
}

/// The questions that these reports do not answer, each only once.
fn gaps(reports: &[Report]) -> impl Iterator<Item = Gap> {
    let mut functions = 0;
    let mut libraries = BTreeSet::new();
    let mut debian = BTreeSet::new();
    let mut gaps = BTreeSet::new();
    for gap in reports.iter().flat_map(|r| &r.not_checked) {
        match gap {
            Gap::WindowsFunctions(count) => functions += count,
            Gap::SystemLibraries(names) => libraries.extend(names),
            Gap::DependencyLibraries(names) => debian.extend(names.iter().cloned()),
            other => drop(gaps.insert(other.clone())),
        }
    }
    if !libraries.is_empty() {
        gaps.insert(Gap::SystemLibraries(libraries));
    }
    if !debian.is_empty() {
        gaps.insert(Gap::DependencyLibraries(debian));
    }
    if functions > 0 {
        gaps.insert(Gap::WindowsFunctions(functions));
    }
    gaps.into_iter()
}

/// What got worse from one release to the next.
pub fn comparison(
    old: &Path,
    new: &Path,
    result: &Comparison,
    known: &[Accepted],
    assumed: &[String],
) -> String {
    let mut lines = Vec::new();
    let worse = result.changes.iter();
    let worse = worse.filter(|change| change.severity != Severity::Info);
    let worse: BTreeSet<_> = worse.map(|change| &change.path).collect();
    let gone: Vec<&Path> = result.gone().collect();
    let count = |count, one, many| match count {
        0 => None,
        1 => Some(format!("1 {one}")),
        count => Some(format!("{count} {many}")),
    };
    let verdict = [
        count(worse.len(), "file got worse", "files got worse"),
        count(gone.len(), "package is gone", "packages are gone"),
    ];
    let verdict: Vec<String> = verdict.into_iter().flatten().collect();
    let verdict = match verdict.as_slice() {
        [] if !known.is_empty() => "only accepted problems are new".to_owned(),
        [] => "nothing got worse".to_owned(),
        parts => parts.join(" and "),
    };
    let sides = [&result.old, &result.new].into_iter();
    let more = not_checked(
        sides
            .map(|side| side.failures.len() + side.unopened.len())
            .sum(),
    );
    lines.push(format!(
        "{}: {verdict} since {}{more}",
        new.display(),
        old.display()
    ));
    let mut groups: Vec<(&Change, Vec<&Path>)> = Vec::new();
    let mut places = BTreeMap::new();
    for change in &result.changes {
        let key = (change.rule, change.severity, &change.message);
        let index = *places.entry(key).or_insert(groups.len());
        match groups.get_mut(index) {
            // Universal files can have the same change for each architecture.
            Some((_, files)) if files.last() == Some(&&*change.path) => {}
            Some((_, files)) => files.push(&change.path),
            None => groups.push((change, vec![&change.path])),
        }
    }
    for (change, files) in groups {
        let (severity, message) = (change.severity, &change.message);
        let rule = change.rule.map(|rule| format!(" ({rule})"));
        let rule = rule.unwrap_or_default();
        lines.push(format!("  {severity}: {message}{rule}"));
        lines.push(format!(
            "    in {}",
            names(files.into_iter(), new, str::to_owned)
        ));
    }
    if !gone.is_empty() {
        let names = names(gone.into_iter(), old, str::to_owned);
        lines.push(format!("  warning: gone, or not recognised: {names}"));
    }
    let added = result.pairs.iter().filter(|pair| pair.old.is_none());
    let added: Vec<&Path> = added.filter_map(|pair| pair.new.as_deref()).collect();
    if !added.is_empty() {
        let names = names(added.into_iter(), new, str::to_owned);
        lines.push(format!("  new, so not compared: {names}"));
    }
    lines.extend(accepted(known, new, str::to_owned));
    lines.extend(assumed.iter().map(|text| format!("  assumed: {text}")));
    lines.extend(gaps(&result.new.reports).map(|gap| format!("  not checked: {gap}")));
    lines.iter().map(|line| visible(line) + "\n").collect()
}

/// The first of some files, by their paths inside `root`.
fn names<'a>(
    files: impl ExactSizeIterator<Item = &'a Path>,
    root: &Path,
    escape: impl Fn(&str) -> String,
) -> String {
    const SHOWN: usize = 3;
    let more = files.len().saturating_sub(SHOWN);
    let name = |file: &Path| match file.strip_prefix(root) {
        Ok(inside) if inside != Path::new("") => escape(&inside.display().to_string()),
        _ => escape(&file.display().to_string()),
    };
    let names = files.take(SHOWN).map(name).collect::<Vec<_>>().join(", ");
    match more {
        0 => names,
        more => format!("{names} and {more} more"),
    }
}

/// Fails for names of files that are not Unicode.
pub fn comparison_json(
    result: &Comparison,
    accepted: &[Accepted],
    assumed: &[String],
) -> serde_json::Result<String> {
    let sides = [&result.old, &result.new];
    let failures = sides.iter().flat_map(|side| &side.failures);
    let unopened = sides.iter().flat_map(|side| &side.unopened);
    let not_checked = (failures.map(|(path, e)| (path, e)))
        .chain(unopened.map(|path| (path, &Error::Unopened)))
        .map(|(path, reason)| NotChecked {
            path,
            reason: reason.to_string(),
        });
    let all = ComparisonJson {
        version: 1,
        assumed,
        changes: &result.changes,
        accepted,
        packages: &result.pairs,
        not_checked: not_checked.collect(),
    };
    Ok(serde_json::to_string_pretty(&all)? + "\n")
}

#[derive(Serialize)]
struct ComparisonJson<'a> {
    /// As in [`Json`].
    version: u32,
    assumed: &'a [String],
    changes: &'a [Change],
    accepted: &'a [Accepted],
    packages: &'a [Pair],
    not_checked: Vec<NotChecked<'a>>,
}

#[derive(Serialize)]
struct NotChecked<'a> {
    path: &'a Path,
    reason: String,
}

/// Fails for names of files that are not Unicode.
pub fn json(checked: &[Checked], missing: &Missing) -> serde_json::Result<String> {
    let mut files = Vec::new();
    for checked in checked {
        files.extend(checked.reports.iter().map(Entry::Report));
        files.extend(checked.not_checked().map(|(path, reason)| Entry::File {
            path,
            arches: [],
            needs: [],
            findings: [],
            not_checked: [reason],
        }));
    }
    let all = Json {
        version: 1,
        assumed: checked.iter().flat_map(|c| &c.assumed).collect(),
        missing: missing.systems.iter().map(System::to_string).collect(),
        accepted: checked.iter().flat_map(Checked::accepted).collect(),
        files,
    };
    Ok(serde_json::to_string_pretty(&all)? + "\n")
}

#[derive(Serialize)]
struct Json<'a> {
    /// Has to rise with every change that breaks scripts. New fields do not.
    version: u32,
    /// Each only once, because several paths can share them.
    assumed: BTreeSet<&'a String>,
    missing: Vec<String>,
    accepted: Vec<&'a Accepted>,
    files: Vec<Entry<'a>>,
}

/// Files that were not checked are in the list, too. Otherwise, scripts would take
/// a list without problems for a good result.
#[derive(Serialize)]
#[serde(untagged)]
enum Entry<'a> {
    Report(&'a Report),
    File {
        path: &'a Path,
        arches: [String; 0],
        needs: [Needs; 0],
        findings: [Finding; 0],
        not_checked: [String; 1],
    },
}

/// Commands for the log of GitHub Actions, which turn into notes on the page of
/// the run and in the checks of the pull request.
///
/// GitHub shows only ten errors and ten warnings of each step. So each problem
/// gets one note, however many files have it.
pub fn github_notes(checked: &[Checked], missing: &Missing) -> String {
    let mut out = String::new();
    // First, because only the first ones are shown.
    for message in missing.messages() {
        let message = command_text(&visible(&message));
        out += &format!("::error title=Crossbin::{message}\n");
    }
    for problem in checked.iter().flat_map(problems) {
        let command = match problem.finding.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Info => continue,
        };
        let mut message = format!(
            "{}\nin {}",
            visible(&problem.finding.message),
            problem.places(visible)
        );
        let programs = problem.needed_by(visible);
        message.extend(programs.map(|programs| format!("\nneeded by {programs}")));
        for (help, fix) in Advice::default().unsaid(&problem) {
            message.extend(help.map(|help| format!("\nhelp: {help}")));
            if let Some(fix) = fix {
                let line = visible(&fix.line);
                message += &format!("\nfix{}: {}\n{line}", audience(fix), fix.how);
            }
        }
        let message = command_text(&message);
        let title = format!("Crossbin%3A {}", problem.finding.rule);
        out += &format!("::{command} title={title}::{message}\n");
    }
    out
}

/// As in <https://github.com/actions/toolkit/blob/main/packages/core/src/command.ts>.
fn command_text(text: &str) -> String {
    text.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

/// Markdown for the page of a run in GitHub Actions.
pub fn github_summary(checked: &[Checked], missing: &Missing) -> String {
    let mut out = "### Crossbin\n".to_owned();
    for message in missing.messages() {
        out += &format!("\n- **error**: {}\n", markdown(&message));
    }
    for checked in checked {
        out += &format!("\n{}\n", markdown(&headline(checked)));
        let mut advice = Advice::default();
        for problem in problems(checked) {
            if problem.finding.severity == Severity::Info {
                continue;
            }
            let programs = problem.needed_by(markdown);
            let programs = programs.map(|programs| format!("<br>needed by {programs}"));
            out += &format!(
                "\n- **{}**: {} (`{}`)<br>in {}{}\n",
                problem.kind(),
                markdown(&problem.finding.message),
                problem.finding.rule,
                problem.places(markdown),
                programs.unwrap_or_default()
            );
            for (help, fix) in advice.unsaid(&problem) {
                out.extend(help.map(|help| format!("\n  Help: {}\n", markdown(help))));
                if let Some(fix) = fix {
                    out += &format!(
                        "\n  Fix{}: {}\n\n  ```sh\n  {}\n  ```\n",
                        audience(fix),
                        markdown(fix.how),
                        visible(&fix.line)
                    );
                }
            }
        }
        for line in accepted(checked.accepted(), &checked.path, markdown) {
            out += &format!("\n- {}\n", line.trim_start());
        }
        for (path, reason) in checked.not_checked().take(10) {
            let path = markdown(&path.display().to_string());
            out += &format!("\n- **not checked**: {path}: {}\n", markdown(&reason));
        }
    }
    out
}

/// A report for GitLab, see <https://docs.gitlab.com/ci/testing/code_quality/>.
pub fn gitlab(checked: &[Checked], missing: &Missing) -> String {
    let mut issues = Vec::new();
    let mut fingerprints = Fingerprints::default();
    let path = checked.first().map(|checked| checked.path.display());
    let path = path.map(|path| path.to_string()).unwrap_or_default();
    for (system, message) in missing.systems.iter().zip(missing.messages()) {
        issues.push(json!({
            "description": message,
            "check_name": "contains",
            "fingerprint": fingerprints.next(&missing_identity(system)).0,
            "severity": "critical",
            "location": {"path": path, "lines": {"begin": 1}},
        }));
    }
    for report in checked.iter().flat_map(|checked| &checked.reports) {
        for finding in &report.findings {
            let severity = match finding.severity {
                Severity::Error => "critical",
                Severity::Warning => "minor",
                Severity::Info => continue,
            };
            let path = report.path.display().to_string().replace('\\', "/");
            let path = path.trim_start_matches("./");
            // GitLab wants another value for each problem.
            let identity = finding.identity(&report.path);
            let fingerprint = match fingerprints.next(&identity) {
                (fingerprint, 1) => fingerprint,
                (_, count) => fingerprints.next(&format!("{identity}\0{count}")).0,
            };
            let advice = finding.help.map_or_else(String::new, |s| format!(" ({s})"));
            issues.push(json!({
                "description": format!("{}{advice}", finding.message),
                "check_name": finding.rule,
                "fingerprint": fingerprint,
                "severity": severity,
                // Binaries have no lines, but GitLab wants one.
                "location": {"path": path, "lines": {"begin": 1}},
            }));
        }
    }
    format!("{:#}\n", json!(issues))
}

/// What makes a missing system the same as in the last report.
fn missing_identity(system: &System) -> String {
    format!("contains\0{system}")
}

/// Other programs compare problems with those of an earlier report by these values.
#[derive(Default)]
struct Fingerprints {
    seen: BTreeMap<String, usize>,
}

impl Fingerprints {
    /// The value, and how many problems of this report have had it so far.
    fn next(&mut self, identity: &str) -> (String, usize) {
        // FNV-1a with 64 bits. The hash must never change with a newer Rust or a
        // newer crate, or all known problems would count as new.
        let hash = (identity.bytes()).fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
        let hash = format!("{hash:016x}");
        let count = self.seen.entry(hash.clone()).or_default();
        *count += 1;
        (hash, *count)
    }
}

/// Keeps names of files and libraries from being read as Markdown or HTML.
fn markdown(text: &str) -> String {
    let mut out = String::new();
    for c in visible(text).chars() {
        if "\\`*_[]<>|#&~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A finding that several files may share.
struct Problem<'a> {
    root: &'a Path,
    finding: &'a Finding,
    /// Files that users notice first come first.
    found: Vec<(&'a Report, &'a Finding)>,
}

impl Problem<'_> {
    /// The severity, and the architecture if the file has several.
    fn kind(&self) -> String {
        let arch = self.finding.arch.as_ref();
        let arch = arch.map_or_else(String::new, |arch| format!(" [{arch}]"));
        format!("{}{arch}", self.finding.severity)
    }

    /// The functions that cause the problem in all files, if they are few.
    fn functions(&self) -> Option<String> {
        const MOST: usize = 5;
        let mut names = BTreeSet::new();
        for (_, finding) in &self.found {
            names.extend(finding.functions.iter().map(String::as_str));
            if finding.functions.is_empty() || names.len() > MOST {
                return None;
            }
        }
        Some(names.into_iter().collect::<Vec<_>>().join(", "))
    }

    fn places(&self, escape: impl Fn(&str) -> String) -> String {
        let files = self.found.iter().map(|(report, _)| &*report.path);
        let files = names(files, self.root, escape);
        if self.is_unlinked() {
            files + ", which no program links"
        } else {
            files
        }
    }

    /// Whether it only concerns libraries that no program links, such as plugins.
    fn is_unlinked(&self) -> bool {
        let mut files = self.found.iter();
        files.all(|(report, _)| report.role == Role::Unlinked)
    }

    /// The programs that do not start because of a library, unless they have the
    /// problem themselves.
    fn needed_by(&self, escape: impl Fn(&str) -> String) -> Option<String> {
        let mut needed_by = BTreeSet::new();
        let mut others = false;
        for (report, _) in &self.found {
            if let Role::Linked { programs, more, .. } = &report.role {
                needed_by.extend(programs.iter().map(|path| &**path));
                others |= more;
            }
        }
        for (report, _) in &self.found {
            needed_by.remove(&*report.path);
        }
        if needed_by.is_empty() {
            return None;
        }
        let mut text = names(needed_by.into_iter(), self.root, &escape);
        if others {
            text += " and others";
        }
        // With several programs, each can have its own way to the library.
        if let [(report, _)] = self.found.as_slice()
            && let Role::Linked {
                programs,
                more: false,
                through: Some(library),
            } = &report.role
            && let ([_], Some(library)) = (programs.as_slice(), library.file_name())
        {
            text += &format!(", through {}", escape(&library.to_string_lossy()));
        }
        Some(text)
    }
}

/// Lists each problem once, however many files have it. The worst come first.
fn problems(checked: &Checked) -> Vec<Problem<'_>> {
    let mut problems: Vec<Problem<'_>> = Vec::new();
    let mut places = BTreeMap::new();
    for report in &checked.reports {
        for finding in &report.findings {
            // The advice may differ, because it depends on the compiler.
            let same = (finding.rule, &finding.arch, &finding.message);
            let place = *places
                .entry((finding.severity, same))
                .or_insert(problems.len());
            if place == problems.len() {
                problems.push(Problem {
                    root: &checked.path,
                    finding,
                    found: Vec::new(),
                });
            }
            if let Some(problem) = problems.get_mut(place) {
                problem.found.push((report, finding));
            }
        }
    }
    for problem in &mut problems {
        problem.found.sort_by_key(|(report, _)| match report.role {
            Role::Program => 0,
            Role::Linked { .. } | Role::Library => 1,
            Role::Unlinked => 2,
        });
    }
    problems.sort_by_key(|problem| {
        let count = Reverse(problem.found.len());
        (problem.finding.severity, problem.is_unlinked(), count)
    });
    problems
}

fn headline(checked: &Checked) -> String {
    let count = |severity| {
        let reports = checked.reports.iter();
        reports.filter(|r| worst(r) == Some(severity)).count()
    };
    let verdict = match (count(Severity::Error), count(Severity::Warning)) {
        (0, 0) if !checked.accepted.is_empty() => "only accepted problems".to_owned(),
        (0, 0) => "no problems found".to_owned(),
        (0, some) => format!("{some} may not run everywhere"),
        (some, _) => format!("{some} will not run everywhere"),
    };
    let binaries = match checked.reports.len() {
        1 => "1 binary".to_owned(),
        count => format!("{count} binaries"),
    };
    let more = not_checked(checked.not_checked().count());
    format!("{}: {binaries}, {verdict}{more}", checked.path.display())
}

/// The reasons are on the standard error output.
fn not_checked(count: usize) -> String {
    match count {
        0 => String::new(),
        1 => ", 1 file not checked".to_owned(),
        count => format!(", {count} files not checked"),
    }
}

fn worst(report: &Report) -> Option<Severity> {
    report.findings.iter().map(|f| f.severity).min()
}

fn audience(fix: &Fix) -> String {
    let toolchain = fix.toolchain;
    toolchain.map_or_else(String::new, |toolchain| format!(" for {toolchain}"))
}

/// Says everything only once.
#[derive(Default)]
struct Advice {
    helps: BTreeSet<&'static str>,
    fixes: BTreeSet<String>,
}

impl Advice {
    fn unsaid<'a>(
        &mut self,
        problem: &Problem<'a>,
    ) -> Vec<(Option<&'static str>, Option<&'a Fix>)> {
        let mut new = Vec::new();
        for (_, finding) in &problem.found {
            let help = finding.help.filter(|help| self.helps.insert(help));
            let fix = finding.fix.as_ref();
            new.push((help, fix.filter(|f| self.fixes.insert(f.line.clone()))));
        }
        new
    }
}
