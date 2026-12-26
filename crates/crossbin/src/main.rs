// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod doctor;

use std::{
    cmp::Reverse,
    collections::BTreeSet,
    ffi::OsString,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use clap::{Parser, Subcommand, ValueEnum};
use crossbin_check::{Finding, Gap, Options, Report, Severity, Version, check_all};
use crossbin_run::{Outcome, Runner};

const MORE: &str = "\
Examples:
  crossbin check dist             Check a program, a package or a directory
  crossbin run tests.exe --all    Run a Windows program with its arguments

Documentation: https://github.com/eseifert/crossbin#documentation";

const CHECK_EXAMPLES: &str = "\
Examples:
  crossbin check mytool.exe
  crossbin check --min-windows 10.0.17763 --min-macos 11.0 dist
  crossbin check --format json mytool-1.0-py3-none-win_amd64.whl

To learn more about a finding, use `crossbin explain RULE`.";

const RUN_EXAMPLES: &str = "\
Examples:
  crossbin run tests.exe --verbose
  crossbin run --timeout 60 --fresh mytool.exe
  CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=\"crossbin run\" \\
    cargo test --target x86_64-pc-windows-gnu

For Go, CMake and Meson, see
https://github.com/eseifert/crossbin/blob/main/docs/guide.md";

/// Check and run Windows and macOS binaries on Linux.
#[derive(Parser)]
#[command(version, after_help = MORE)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Find reasons why binaries would not start on a user's machine.
    ///
    /// Nothing is executed. Exits with 1 if there are errors, and with 2 if a
    /// file could not be checked.
    #[command(after_long_help = CHECK_EXAMPLES)]
    Check {
        /// Binaries, packages (.whl, .gem, .jar, .zip, .tar.gz, .tgz), or
        /// directories to search for both.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Oldest Windows version that has to work, such as 8.1, 10 or 10.0.17763.
        #[arg(long, value_name = "VERSION", default_value_t = Options::default().min_windows)]
        min_windows: Version,
        /// Oldest macOS version that has to work, such as 11.0. Without it, the
        /// version that a file asks for is accepted.
        #[arg(long, value_name = "VERSION")]
        min_macos: Option<Version>,
        /// Leave out what this rule finds. Can be used several times.
        #[arg(long, value_name = "RULE", value_parser = known_rule)]
        ignore: Vec<String>,
        /// Exit with 1 for warnings, too.
        #[arg(long)]
        strict: bool,
        /// Text for people or JSON for scripts.
        #[arg(long, value_enum, default_value_t = Output::Text)]
        format: Output,
    },
    /// Explain a rule of `check` and how to solve the problem.
    ///
    /// Without a rule, lists all of them.
    Explain {
        /// The name in brackets after a finding, such as win-vc-runtime.
        rule: Option<String>,
    },
    /// Run a binary, using Wine or Darling as needed.
    ///
    /// Exits with the program's own exit code, with 124 after a timeout, and
    /// with 125 if the program could not be started. This is not a sandbox: the
    /// program can reach all your files.
    #[command(after_long_help = RUN_EXAMPLES)]
    Run {
        /// Give up after this many seconds.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Hide the Visual C++ runtimes that Wine brings along, as a newly
        /// installed Windows does not have them. Only for Windows programs.
        #[arg(long)]
        fresh: bool,
        /// A Windows, macOS or Linux program.
        program: PathBuf,
        /// Everything after the program is passed on to it.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Show what is missing to run programs and tests for Windows and macOS here.
    ///
    /// Builds and runs a small program with Cargo and Go if they are installed.
    /// Exits with 1 if there is neither Wine nor Darling.
    Doctor,
    /// Stop emulator processes left over from earlier runs.
    Stop,
}

#[derive(Clone, Copy, ValueEnum)]
enum Output {
    Text,
    Json,
}

const TIMED_OUT: u8 = 124;
const NOT_STARTED: u8 = 125;

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Check {
            paths,
            min_windows,
            min_macos,
            ignore,
            strict,
            format,
        } => {
            let options = Options {
                min_windows,
                min_macos,
            };
            let worst = check_paths(&paths, &options, &ignore, format);
            match worst {
                Err(Incomplete) => ExitCode::from(2),
                Ok(Some(Severity::Error)) => ExitCode::from(1),
                Ok(Some(Severity::Warning)) if strict => ExitCode::from(1),
                Ok(_) => ExitCode::SUCCESS,
            }
        }
        Command::Explain { rule } => explain(rule.as_deref()),
        Command::Run {
            timeout,
            fresh,
            program,
            args,
        } => match (Runner {
            fresh,
            ..Runner::from_env()
        })
        .run(&program, &args, timeout.map(Duration::from_secs))
        {
            Ok(Outcome::Exited(code)) => ExitCode::from(code as u8),
            Ok(Outcome::Signaled(signal)) => ExitCode::from(128 + signal as u8),
            Ok(Outcome::TimedOut) => {
                eprintln!("crossbin: {} timed out", program.display());
                ExitCode::from(TIMED_OUT)
            }
            Err(e) => {
                eprintln!("crossbin: {e}");
                ExitCode::from(NOT_STARTED)
            }
        },
        Command::Doctor => doctor::run(),
        Command::Stop => match Runner::from_env().stop() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("crossbin: {e}");
                ExitCode::FAILURE
            }
        },
    }
}

fn explain(rule: Option<&str>) -> ExitCode {
    let Some(rule) = rule else {
        for rule in crossbin_check::rules() {
            println!("{rule}");
        }
        return ExitCode::SUCCESS;
    };
    match crossbin_check::explain(rule) {
        Some(text) => {
            println!("{rule}\n\n{text}");
            ExitCode::SUCCESS
        }
        None => {
            eprintln!("crossbin: no rule `{rule}`; `crossbin explain` lists all");
            ExitCode::from(2)
        }
    }
}

fn known_rule(name: &str) -> Result<String, &'static str> {
    crossbin_check::rules()
        .find(|rule| *rule == name)
        .map(str::to_owned)
        .ok_or("no such rule; `crossbin explain` lists all")
}

/// Something could not be checked.
struct Incomplete;

/// Returns the worst severity that was found.
fn check_paths(
    paths: &[PathBuf],
    options: &Options,
    ignore: &[String],
    format: Output,
) -> Result<Option<Severity>, Incomplete> {
    let mut reports = Vec::new();
    let mut failed = false;
    for path in paths {
        let mut checked = check_all(path, options);
        for report in &mut checked.reports {
            report
                .findings
                .retain(|finding| !ignore.iter().any(|rule| rule == finding.rule));
        }
        for (file, e) in &checked.failures {
            eprintln!("crossbin: {}: {e}", file.display());
            failed = true;
        }
        if checked.reports.is_empty() && checked.failures.is_empty() {
            eprintln!("crossbin: {}: contains no binaries", path.display());
            failed = true;
        }
        if let Output::Text = format {
            match checked.reports.as_slice() {
                [report] => print(report),
                reports => print_together(path, reports),
            }
        }
        reports.extend(checked.reports);
    }
    if let Output::Json = format {
        match serde_json::to_string_pretty(&reports) {
            Ok(json) => println!("{json}"),
            Err(e) => {
                eprintln!("crossbin: {e}");
                failed = true;
            }
        }
    }
    if failed {
        return Err(Incomplete);
    }
    let findings = reports.iter().flat_map(|report| &report.findings);
    Ok(findings.map(|finding| finding.severity).min())
}

/// Lists each problem once, however many files have it.
fn print_together(path: &Path, reports: &[Report]) {
    if reports.is_empty() {
        return;
    }
    let count = |severity| {
        let has = |r: &&Report| r.findings.iter().map(|f| f.severity).min() == Some(severity);
        reports.iter().filter(has).count()
    };
    let verdict = match (count(Severity::Error), count(Severity::Warning)) {
        (0, 0) => "no problems found".to_owned(),
        (0, some) => format!("{some} may not run everywhere"),
        (some, _) => format!("{some} will not run everywhere"),
    };
    println!("{}: {} binaries, {verdict}", path.display(), reports.len());

    let mut groups: Vec<Vec<(&Report, &Finding)>> = Vec::new();
    for report in reports {
        for finding in &report.findings {
            // The advice may differ, because it depends on the compiler.
            let same = |other: &Finding| {
                (other.rule, other.severity, &other.arch, &other.message)
                    == (
                        finding.rule,
                        finding.severity,
                        &finding.arch,
                        &finding.message,
                    )
            };
            match groups.iter_mut().find(|group| same(group[0].1)) {
                Some(group) => group.push((report, finding)),
                None => groups.push(vec![(report, finding)]),
            }
        }
    }
    groups.sort_by_key(|group| (group[0].1.severity, Reverse(group.len())));
    let mut advice = Advice::default();
    for group in groups {
        const SHOWN: usize = 3;
        print_finding(group[0].1);
        let names: Vec<String> = group
            .iter()
            .take(SHOWN)
            .map(|(report, _)| {
                let file = &report.path;
                file.strip_prefix(path)
                    .unwrap_or(file)
                    .display()
                    .to_string()
            })
            .collect();
        let more = match group.len().saturating_sub(SHOWN) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        println!("    in {}{more}", names.join(", "));
        for (_, finding) in group {
            advice.print(finding);
        }
    }

    let gaps = || reports.iter().flat_map(|report| &report.not_checked);
    let functions = gaps()
        .map(|gap| match gap {
            Gap::WindowsFunctions(count) => *count,
            Gap::MacFunctions => 0,
        })
        .sum();
    if functions > 0 {
        println!("  not checked: {}", Gap::WindowsFunctions(functions));
    }
    if gaps().any(|gap| *gap == Gap::MacFunctions) {
        println!("  not checked: {}", Gap::MacFunctions);
    }
}

fn print(report: &Report) {
    let worst = report.findings.iter().map(|f| f.severity).min();
    let verdict = match worst {
        Some(Severity::Error) => "will not run everywhere",
        Some(Severity::Warning) => "may not run everywhere",
        _ => "no problems found",
    };
    let arches = report.identity.arches.join(", ");
    println!("{} ({arches}): {verdict}", report.path.display());
    let mut advice = Advice::default();
    for finding in &report.findings {
        print_finding(finding);
        advice.print(finding);
    }
    for question in &report.not_checked {
        println!("  not checked: {question}");
    }
}

fn print_finding(finding: &Finding) {
    let arch = finding
        .arch
        .as_ref()
        .map_or_else(String::new, |arch| format!(" [{arch}]"));
    println!(
        "  {}{arch}: {} ({})",
        finding.severity, finding.message, finding.rule
    );
}

/// Says everything only once.
#[derive(Default)]
struct Advice {
    helps: BTreeSet<&'static str>,
    fixes: BTreeSet<String>,
}

impl Advice {
    fn print(&mut self, finding: &Finding) {
        if let Some(help) = finding.help.filter(|help| self.helps.insert(help)) {
            println!("    help: {help}");
        }
        if let Some(fix) = &finding.fix
            && self.fixes.insert(fix.line.clone())
        {
            let toolchain = fix
                .toolchain
                .map_or_else(String::new, |toolchain| format!(" for {toolchain}"));
            println!("    fix{toolchain}: {}", fix.how);
            println!("      {}", fix.line);
        }
    }
}
