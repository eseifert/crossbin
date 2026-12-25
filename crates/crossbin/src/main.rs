// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::{
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use clap::{Parser, Subcommand, ValueEnum};
use crossbin_check::{Error, Options, Report, Severity, Version, check};
use crossbin_run::{Outcome, Runner};

/// Check and run Windows and macOS binaries on Linux.
#[derive(Parser)]
#[command(version)]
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
    Check {
        /// Binaries, or directories to search for them.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        /// Oldest Windows version that has to work.
        #[arg(long, value_name = "VERSION", default_value_t = Options::default().min_windows)]
        min_windows: Version,
        /// Oldest macOS version that has to work.
        #[arg(long, value_name = "VERSION")]
        min_macos: Option<Version>,
        #[arg(long, value_enum, default_value_t = Output::Text)]
        format: Output,
    },
    /// Run a binary, using Wine or Darling as needed.
    ///
    /// Exits with the program's own exit code, with 124 after a timeout, and
    /// with 125 if the program could not be started.
    Run {
        /// Give up after this many seconds.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        program: PathBuf,
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<OsString>,
    },
    /// Show which emulators are available.
    Backends,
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
            format,
        } => {
            let options = Options {
                min_windows,
                min_macos,
            };
            check_all(&paths, &options, format)
        }
        Command::Run {
            timeout,
            program,
            args,
        } => match Runner::from_env().run(&program, &args, timeout.map(Duration::from_secs)) {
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
        Command::Backends => {
            for (name, state) in Runner::from_env().describe() {
                match state {
                    Ok(description) => println!("{name}: {description}"),
                    Err(e) => println!("{name}: unavailable ({e})"),
                }
            }
            ExitCode::SUCCESS
        }
        Command::Stop => match Runner::from_env().stop() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("crossbin: {e}");
                ExitCode::FAILURE
            }
        },
    }
}

fn check_all(paths: &[PathBuf], options: &Options, format: Output) -> ExitCode {
    let mut reports = Vec::new();
    let mut failed = false;
    for path in paths {
        let mut files = Vec::new();
        let named = !path.is_dir();
        if let Err(e) = collect(path, &mut files) {
            eprintln!("crossbin: {}: {e}", path.display());
            failed = true;
        }
        let before = reports.len();
        for file in files {
            match check(&file, options) {
                Ok(report) => reports.push(report),
                // Directories contain all sorts of files, but a file asked for by name must be checked.
                Err(Error::Unsupported) if !named => {}
                Err(e) => {
                    eprintln!("crossbin: {}: {e}", file.display());
                    failed = true;
                }
            }
        }
        if !named && reports.len() == before {
            eprintln!("crossbin: {}: contains no binaries", path.display());
            failed = true;
        }
    }
    match format {
        Output::Text => reports.iter().for_each(print),
        Output::Json => match serde_json::to_string_pretty(&reports) {
            Ok(json) => println!("{json}"),
            Err(e) => {
                eprintln!("crossbin: {e}");
                failed = true;
            }
        },
    }
    if failed {
        ExitCode::from(2)
    } else if reports.iter().any(Report::has_errors) {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn collect(path: &Path, files: &mut Vec<PathBuf>) -> io::Result<()> {
    if !path.is_dir() {
        files.push(path.to_owned());
        return Ok(());
    }
    let mut entries = fs::read_dir(path)?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        // Does not follow links, which could lead in circles.
        let kind = entry.file_type()?;
        if kind.is_dir() {
            collect(&entry.path(), files)?;
        } else if kind.is_file() {
            files.push(entry.path());
        }
    }
    Ok(())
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
    for finding in &report.findings {
        let arch = finding
            .arch
            .as_ref()
            .map_or_else(String::new, |arch| format!(" [{arch}]"));
        println!(
            "  {}{arch}: {} ({})",
            finding.severity, finding.message, finding.rule
        );
        if let Some(help) = finding.help {
            println!("    help: {help}");
        }
    }
    for question in &report.not_checked {
        println!("  not checked: {question}");
    }
}
