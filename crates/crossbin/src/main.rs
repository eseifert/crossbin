// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

mod accept;
mod config;
mod contains;
#[cfg(target_os = "linux")]
mod doctor;
// The pages have all commands, and only Linux does.
#[cfg(all(test, target_os = "linux"))]
mod man;
mod report;
#[cfg(target_os = "linux")]
mod run;

use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use accept::Exceptions;
use clap::{
    ArgMatches, CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum, parser::ValueSource,
};
use config::Config;
use contains::Missing;
use crossbin_check::{Format as System, Options, Report, Severity, Version, check_all, compare};
use report::Checked;

#[cfg(target_os = "linux")]
const MORE: &str = "\
Examples:
  crossbin check dist             Check a program, a package or a directory
  crossbin run tests.exe --all    Run a Windows program with its arguments

For AI agents:
  crossbin explain RULE           Tell how to solve a problem that `check` found
  crossbin run --timeout 60 ...   Never wait forever for a program
  https://github.com/eseifert/crossbin/tree/main/skills

Documentation: https://github.com/eseifert/crossbin#documentation";

#[cfg(not(target_os = "linux"))]
const MORE: &str = "\
Examples:
  crossbin check dist             Check a program, a package or a directory
  crossbin compare 1.0 1.1        Find out what got worse since the last release

For AI agents:
  crossbin explain RULE           Tell how to solve a problem that `check` found
  https://github.com/eseifert/crossbin/tree/main/skills

On Linux, Crossbin can also run programs for Windows and macOS.

Documentation: https://github.com/eseifert/crossbin#documentation";

const CHECK_EXAMPLES: &str = "\
Examples:
  crossbin check mytool.exe
  crossbin check --min-windows 10.0.19045 --min-macos 11.0 dist
  crossbin check --format json mytool-1.0-py3-none-win_amd64.whl

To learn more about a finding, use `crossbin explain RULE`.";

const COMPARE_EXAMPLES: &str = "\
Examples:
  crossbin compare mytool-1.0 mytool-1.1
  crossbin compare mytool-1.0.zip mytool-1.1.zip
  crossbin compare --min-glibc 2.34 last-release dist";

#[cfg(target_os = "linux")]
const RUN_EXAMPLES: &str = "\
Examples:
  crossbin run tests.exe --verbose
  crossbin run --timeout 60 --fresh mytool.exe
  CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=\"crossbin run\" \\
    cargo test --target x86_64-pc-windows-gnu

For Go, CMake and Meson, see
https://github.com/eseifert/crossbin/blob/main/docs/guide.md";

/// Find out why binaries for Windows, macOS and Linux would not start elsewhere,
/// and run them on Linux.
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
        /// Binaries, packages (.zip, .whl, .gem, .jar, .tar.gz, .tar.xz, ...), or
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
        /// Oldest version of the GNU C library that has to work on Linux, such as
        /// 2.35 [default: 2.28, or what a Python wheel, .deb or .rpm file promises]
        #[arg(long, value_name = "VERSION")]
        min_glibc: Option<Version>,
        /// Read the settings of the project from this file [default: crossbin.toml in
        /// the current directory, if there is one]
        #[arg(long, value_name = "FILE")]
        config: Option<PathBuf>,
        /// Leave out what this rule finds. Can be used several times.
        #[arg(long, value_name = "RULE", value_parser = known_rule)]
        ignore: Vec<String>,
        /// Fail if there is nothing for this system, such as windows-x86_64 or
        /// macos-arm64. Can be used several times.
        #[arg(long, value_name = "SYSTEM")]
        contains: Vec<contains::System>,
        /// Exit with 1 for warnings, too.
        #[arg(long)]
        strict: bool,
        /// Do not list the problems that crossbin.toml accepts.
        #[arg(long)]
        omit_accepted: bool,
        /// How to report the results.
        #[arg(long, value_enum, default_value_t = Format::Text)]
        format: Format,
        /// Write the report to this file, and the text to the screen.
        #[arg(long, value_name = "FILE")]
        output: Option<PathBuf>,
    },
    /// Find out what got worse since the last release.
    ///
    /// Tells which files need a newer Windows, macOS or glibc than before, and which
    /// problems the last release did not have. Nothing is executed. Exits with 1
    /// for errors, and with 2 if a file could not be checked.
    #[command(after_long_help = COMPARE_EXAMPLES)]
    Compare {
        /// The last release: a directory with its files, a package or a binary.
        old: PathBuf,
        /// The new one.
        new: PathBuf,
        /// Files may need up to this Windows version, whatever the last release
        /// needed.
        #[arg(long, value_name = "VERSION", default_value_t = Options::default().min_windows)]
        min_windows: Version,
        /// Files may need up to this macOS version. Without it, none may need a
        /// newer one than before.
        #[arg(long, value_name = "VERSION")]
        min_macos: Option<Version>,
        /// Files may need up to this version of the GNU C library.
        #[arg(long, value_name = "VERSION", default_value_t = Options::OLDEST_GLIBC)]
        min_glibc: Version,
        /// Read the settings of the project from this file [default: crossbin.toml in
        /// the current directory, if there is one]
        #[arg(long, value_name = "FILE")]
        config: Option<PathBuf>,
        /// Exit with 1 for warnings, too.
        #[arg(long)]
        strict: bool,
        /// How to report the results.
        #[arg(long, value_enum, default_value_t = CompareFormat::Text)]
        format: CompareFormat,
    },
    /// Explain a rule of `check` and how to solve the problem.
    ///
    /// Without a rule, lists all of them.
    Explain {
        /// The name in brackets after a finding, such as win-vc-runtime.
        rule: Option<String>,
    },
    /// Needs Linux.
    #[cfg(not(target_os = "linux"))]
    #[command(hide = true, aliases = ["doctor", "stop"], disable_help_flag = true)]
    Run {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Run a binary, using Wine or Darling as needed.
    ///
    /// Exits with the program's own exit code, with 124 after a timeout, and
    /// with 125 if the program could not be started. This is not a sandbox: the
    /// program can reach all your files.
    #[cfg(target_os = "linux")]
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
    #[cfg(target_os = "linux")]
    Doctor,
    /// Stop emulator processes left over from earlier runs.
    #[cfg(target_os = "linux")]
    Stop,
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    /// For people and AI agents.
    Text,
    /// For scripts.
    Json,
    /// Text with notes for GitHub Actions.
    Github,
    /// A code quality report for GitLab.
    Gitlab,
    /// For code scanning on GitHub, and other programs that read SARIF 2.1.0.
    Sarif,
}

#[derive(Clone, Copy, ValueEnum)]
enum CompareFormat {
    /// For people and AI agents.
    Text,
    /// For scripts.
    Json,
}

fn main() -> ExitCode {
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    match cli.command {
        Command::Check {
            paths,
            min_windows,
            min_macos,
            min_glibc,
            config,
            ignore,
            contains,
            strict,
            omit_accepted,
            format,
            output,
        } => {
            let config = match Config::load(config.as_deref()) {
                Ok(config) => config,
                Err(e) => return fail(&e),
            };
            let given = |option| {
                let check = matches.subcommand_matches("check");
                check.is_some_and(|check| is_given(check, option))
            };
            let min_windows = given("min_windows").then_some(min_windows);
            let options = Options {
                min_windows: (min_windows.or(config.min_windows))
                    .unwrap_or(Options::default().min_windows),
                min_macos: min_macos.or(config.min_macos),
                min_glibc: min_glibc.or(config.min_glibc),
            };
            let mut checked = check_paths(&paths, &options, &ignore, &config);
            for checked in &mut checked {
                checked.omit_accepted = omit_accepted;
                let assumed = [
                    (System::Pe, config.origin(
                        min_windows,
                        config.min_windows,
                        |version| format!("has to work on Windows {version} and later"),
                        Some(&format!("has to work on Windows {} and later (--min-windows)", options.min_windows)),
                    )),
                    (System::Elf, config.origin(
                        min_glibc,
                        config.min_glibc,
                        |version| format!("has to work with glibc {version} and later"),
                        Some(&format!(
                            "has to work with glibc {} and later, unless the package promises something else (--min-glibc)",
                            Options::OLDEST_GLIBC
                        )),
                    )),
                    (System::MachO, config.origin(
                        min_macos,
                        config.min_macos,
                        |version| format!("has to work on macOS {version} and later"),
                        Some("macOS may be as new as each file asks for (--min-macos)"),
                    )),
                ];
                checked.assumed = relevant(assumed, &checked.reports);
            }
            let missing = if contains.is_empty() {
                let file = config.path.clone().unwrap_or_default();
                Missing::of(&config.contains, file.display().to_string(), &checked)
            } else {
                Missing::of(&contains, "--contains".to_owned(), &checked)
            };
            if let Err(e) = write_report(&checked, &missing, format, output.as_deref()) {
                eprintln!("crossbin: {e}");
                return ExitCode::from(2);
            }
            let reports = checked.iter().flat_map(|checked| &checked.reports);
            let findings = reports.flat_map(|report| &report.findings);
            let worst = findings.map(|finding| finding.severity).min();
            if checked.iter().any(Checked::is_incomplete) {
                ExitCode::from(2)
            } else if worst == Some(Severity::Error)
                || strict && worst == Some(Severity::Warning)
                || !missing.systems.is_empty()
            {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Command::Compare {
            old,
            new,
            min_windows,
            min_macos,
            min_glibc,
            config,
            strict,
            format,
        } => {
            let config = match Config::load(config.as_deref()) {
                Ok(config) => config,
                Err(e) => return fail(&e),
            };
            let given = |option| {
                let compare = matches.subcommand_matches("compare");
                compare.is_some_and(|compare| is_given(compare, option))
            };
            let min_windows = given("min_windows").then_some(min_windows);
            let min_glibc = given("min_glibc").then_some(min_glibc);
            let options = Options {
                min_windows: (min_windows.or(config.min_windows))
                    .unwrap_or(Options::default().min_windows),
                min_macos: min_macos.or(config.min_macos),
                min_glibc: min_glibc
                    .or(config.min_glibc)
                    .or(Some(Options::OLDEST_GLIBC)),
            };
            let mut result = compare(&old, &new, &options);
            let mut exceptions = Exceptions::new(&config);
            let mut accepted = Vec::new();
            result.changes.retain(|change| {
                let what = (
                    change.severity,
                    change.rule.unwrap_or_default(),
                    &*change.message,
                );
                let known = exceptions.accept(&new, &change.path, what, Some(&change.arch));
                let is_known = known.is_some();
                accepted.extend(known);
                !is_known
            });
            let assumed = [
                (
                    System::Pe,
                    config.origin(
                        min_windows,
                        config.min_windows,
                        |version| format!("may need up to Windows {version}"),
                        Some(&format!(
                            "may need up to Windows {} (--min-windows)",
                            options.min_windows
                        )),
                    ),
                ),
                (
                    System::Elf,
                    config.origin(
                        min_glibc,
                        config.min_glibc,
                        |version| format!("may need up to glibc {version}"),
                        Some(&format!(
                            "may need up to glibc {} (--min-glibc)",
                            Options::OLDEST_GLIBC
                        )),
                    ),
                ),
                (
                    System::MachO,
                    config.origin(
                        min_macos,
                        config.min_macos,
                        |version| format!("may need up to macOS {version}"),
                        None,
                    ),
                ),
            ];
            let assumed = relevant(assumed, &result.new.reports);
            let mut is_incomplete = false;
            for (path, checked) in [(&old, &result.old), (&new, &result.new)] {
                warn(path, checked);
                is_incomplete |= checked.reports.is_empty() || !checked.failures.is_empty();
            }
            let text = match format {
                CompareFormat::Text => {
                    Ok(report::comparison(&old, &new, &result, &accepted, &assumed))
                }
                CompareFormat::Json => {
                    report::comparison_json(&result, &accepted, &assumed).map_err(io::Error::from)
                }
            };
            if let Err(e) = text.and_then(|text| print(&text)) {
                eprintln!("crossbin: {e}");
                return ExitCode::from(2);
            }
            let worst = result.changes.iter().map(|change| change.severity).min();
            let is_worse = worst == Some(Severity::Error)
                || strict && (worst == Some(Severity::Warning) || result.gone().next().is_some());
            if is_incomplete {
                ExitCode::from(2)
            } else if is_worse {
                ExitCode::from(1)
            } else {
                ExitCode::SUCCESS
            }
        }
        Command::Explain { rule } => explain(rule.as_deref()),
        #[cfg(not(target_os = "linux"))]
        Command::Run { .. } => {
            fail("only Crossbin for Linux can run programs; this one can check them")
        }
        #[cfg(target_os = "linux")]
        Command::Run {
            timeout,
            fresh,
            program,
            args,
        } => run::run(&program, &args, timeout, fresh),
        #[cfg(target_os = "linux")]
        Command::Doctor => doctor::run(),
        #[cfg(target_os = "linux")]
        Command::Stop => run::stop(),
    }
}

fn explain(rule: Option<&str>) -> ExitCode {
    let Some(rule) = rule else {
        for rule in crossbin_check::rules() {
            println!("{rule}: {}", summary(rule));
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

/// The first sentence of the explanation, which follows the severity.
fn summary(rule: &str) -> String {
    let text = crossbin_check::explain(rule).unwrap_or_default();
    let text = text.replace('*', "");
    text.split(". ").nth(1).unwrap_or_default().to_owned()
}

/// What was assumed about the systems that these files are for.
fn relevant(assumed: [(System, Option<String>); 3], reports: &[Report]) -> Vec<String> {
    let has = |system| {
        reports
            .iter()
            .any(|report| report.identity.format == system)
    };
    let assumed = assumed.into_iter().filter(|(system, _)| has(*system));
    assumed.filter_map(|(_, text)| text).collect()
}

fn fail(message: &str) -> ExitCode {
    eprintln!("crossbin: {}", report::visible(message));
    ExitCode::from(2)
}

fn is_given(matches: &ArgMatches, option: &str) -> bool {
    matches.value_source(option) == Some(ValueSource::CommandLine)
}

fn known_rule(name: &str) -> Result<String, &'static str> {
    crossbin_check::rules()
        .find(|rule| *rule == name)
        .map(str::to_owned)
        .ok_or("no such rule; `crossbin explain` lists all")
}

fn check_paths(
    paths: &[PathBuf],
    options: &Options,
    ignore: &[String],
    config: &Config,
) -> Vec<Checked> {
    let mut exceptions = Exceptions::new(config);
    let check = |path: &PathBuf| {
        let mut checked = check_all(path, options);
        warn(path, &checked);
        let mut accepted = Vec::new();
        for report in &mut checked.reports {
            let file = &report.path;
            report.findings.retain(|finding| {
                if ignore.iter().any(|rule| rule == finding.rule) {
                    return false;
                }
                let what = (finding.severity, finding.rule, &*finding.message);
                let new = exceptions.accept(path, file, what, finding.arch.as_ref());
                let is_accepted = new.is_some();
                accepted.extend(new);
                !is_accepted
            });
        }
        Checked {
            path: path.clone(),
            reports: checked.reports,
            failures: checked.failures,
            unopened: checked.unopened,
            accepted,
            omit_accepted: false,
            assumed: Vec::new(),
        }
    };
    let checked: Vec<Checked> = paths.iter().map(check).collect();
    let files = checked.iter().flat_map(|checked| {
        let reports = checked.reports.iter();
        reports.map(|report| (&*checked.path, report))
    });
    exceptions.name_unneeded(files);
    checked
}

/// Says what was not checked.
fn warn(path: &Path, checked: &crossbin_check::Checked) {
    for (file, e) in &checked.failures {
        let text = format!("{}: {e}", file.display());
        eprintln!("crossbin: {}", report::visible(&text));
    }
    if !checked.unopened.is_empty() {
        let files = checked
            .unopened
            .iter()
            .map(|file| file.display().to_string());
        let mut names: Vec<_> = files.take(10).collect();
        if let more @ 1.. = checked.unopened.len() - names.len() {
            names.push(format!("{more} more"));
        }
        eprintln!(
            "crossbin: skipped, unpack these first, for example with 7-Zip: {}",
            report::visible(&names.join(", "))
        );
    }
    if checked.reports.is_empty() && checked.failures.is_empty() && checked.unopened.is_empty() {
        eprintln!("crossbin: {}: contains no binaries", path.display());
    }
}

fn write_report(
    checked: &[Checked],
    missing: &Missing,
    format: Format,
    output: Option<&Path>,
) -> io::Result<()> {
    let report = match format {
        Format::Text => report::text(checked, missing),
        Format::Json => report::json(checked, missing)?,
        Format::Gitlab => report::gitlab(checked, missing),
        Format::Sarif => report::sarif(checked, missing)?,
        Format::Github => {
            if let Some(file) = env::var_os("GITHUB_STEP_SUMMARY") {
                let mut file = fs::OpenOptions::new()
                    .append(true)
                    .create(true)
                    .open(file)?;
                file.write_all(report::github_summary(checked, missing).as_bytes())?;
            }
            report::text(checked, missing) + &report::github_notes(checked, missing)
        }
    };
    let screen = if let Some(file) = output {
        fs::write(file, report)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", file.display())))?;
        report::text(checked, missing)
    } else {
        report
    };
    print(&screen)
}

fn print(text: &str) -> io::Result<()> {
    match io::stdout().write_all(text.as_bytes()) {
        // Someone has seen enough, as with `crossbin check dist | head`.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result,
    }
}
