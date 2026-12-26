// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Finds out what is missing for building and testing Windows and macOS
//! programs on this machine.
//!
//! Builds and runs a small program instead of looking for files and settings:
//! only Cargo and Go know all the places where those can be.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::{Command, ExitCode, Output, Stdio},
};

use crossbin_run::{Error, Runner};

struct Missing {
    what: String,
    fix: String,
}

type Check = Result<String, Missing>;

fn missing(what: impl Into<String>, fix: impl Into<String>) -> Missing {
    Missing {
        what: what.into(),
        fix: fix.into(),
    }
}

pub fn run() -> ExitCode {
    let mut usable = false;
    let mut wine = false;
    for (name, state) in Runner::from_env().describe() {
        usable |= state.is_ok();
        wine |= name == "Wine" && state.is_ok();
        let fix = match name {
            "Wine" => "Install Wine to run Windows programs.",
            _ => {
                "Install Darling to run macOS programs, see https://www.darlinghq.org.\n\
                 This builds a container with it:\n\
                 https://github.com/eseifert/crossbin/blob/main/tools/darling.Containerfile"
            }
        };
        let check = state.map_err(|e| match e {
            Error::Missing(_) => missing("not found", fix),
            e => missing(e.to_string(), fix),
        });
        show(name, check);
    }
    if wine {
        show("Tools for tests", tools());
    }
    for (name, check) in [("Cargo", cargo as fn(bool) -> _), ("Go", go)] {
        if installed(name) {
            eprintln!(
                "crossbin: trying a Windows program with {name} (slow when it sets up Wine) ..."
            );
            show(name, check(wine).unwrap_or_else(|e| Err(failed(&e))));
        }
    }
    if usable {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn show(name: &str, check: Check) {
    match check {
        Ok(state) => println!("ok       {name}: {state}"),
        Err(Missing { what, fix }) => {
            println!("missing  {name}: {what}");
            for line in fix.lines() {
                println!("           {line}");
            }
        }
    }
}

fn installed(name: &str) -> bool {
    let name = name.to_lowercase();
    env::var_os("PATH")
        .is_some_and(|path| env::split_paths(&path).any(|dir| dir.join(&name).is_file()))
}

/// For whatever nobody has thought of yet.
fn failed(message: &impl ToString) -> Missing {
    let message = message.to_string();
    let error = message.lines().find(|line| line.contains("error"));
    missing(
        error.or(message.lines().next()).unwrap_or("failed"),
        "Crossbin does not know this problem. The message comes from the tool itself.",
    )
}

/// Programs that tests expect because GitHub's Windows machines have them.
fn tools() -> Check {
    let path = env::var("WINEPATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = path.split(';').filter_map(linux_path).collect();
    let absent: Vec<&str> = ["sh", "echo"]
        .into_iter()
        .filter(|tool| {
            !dirs
                .iter()
                .any(|dir| dir.join(format!("{tool}.exe")).is_file())
        })
        .collect();
    if absent.is_empty() {
        return Ok("found sh and echo".into());
    }
    Err(missing(
        format!("no Windows version of {}", absent.join(" and ")),
        "Only needed if your tests call them. Put them into a directory, for example\n\
         as copies of busybox64.exe from https://frippery.org/busybox/, and set\n\
         export WINEPATH='Z:\\path\\to\\directory'",
    ))
}

/// Wine shows the whole file system as drive Z.
fn linux_path(windows: &str) -> Option<PathBuf> {
    let path = windows
        .strip_prefix("Z:")
        .or_else(|| windows.strip_prefix("z:"))?;
    Some(path.replace('\\', "/").into())
}

const TARGET: &str = "x86_64-pc-windows-gnu";

/// The program's exit code. It shows that the program itself has run.
const CODE: i32 = 7;

fn cargo(wine: bool) -> io::Result<Check> {
    let dir = tempfile::tempdir()?;
    let manifest = dir.path().join("Cargo.toml");
    fs::write(
        &manifest,
        "[package]\nname = \"probe\"\nedition = \"2021\"\n[workspace]\n",
    )?;
    fs::create_dir(dir.path().join("src"))?;
    fs::write(
        dir.path().join("src/main.rs"),
        format!("fn main() {{ std::process::exit({CODE}) }}"),
    )?;
    // Stays in the current directory, whose settings are to be tried.
    let cargo = |verb| {
        output(
            Command::new("cargo")
                .args([verb, "--offline", "--target", TARGET, "--manifest-path"])
                .arg(&manifest)
                .arg("--target-dir")
                .arg(dir.path().join("target")),
        )
    };
    let build = cargo("build")?;
    if !build.status.success() {
        return Ok(Err(link_problem(&String::from_utf8_lossy(&build.stderr))));
    }
    if wine && cargo("run")?.status.code() != Some(CODE) {
        return Ok(Err(missing(
            "builds Windows programs but does not run them",
            "export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER=\"crossbin run\"",
        )));
    }
    Ok(Ok(success(wine)))
}

fn link_problem(message: &str) -> Missing {
    if message.contains("can't find crate for `std`") {
        missing(
            "no standard library for Windows",
            format!("rustup target add {TARGET}"),
        )
    } else if message.contains("linker `x86_64-w64-mingw32-gcc` not found") {
        missing(
            "no MinGW compiler, which links Windows programs",
            "Debian, Ubuntu: apt install gcc-mingw-w64-x86-64\n\
             Fedora: dnf install mingw64-gcc\n\
             Gentoo: emerge dev-util/mingw64-toolchain",
        )
    } else if message.contains("-lgcc_eh") {
        // Compilers without shared libraries have its contents in libgcc.
        missing(
            "this MinGW compiler has no libgcc_eh, which Rust asks for",
            "Refer to libgcc, which has the same contents here:\n\
             mkdir -p ~/.local/lib/mingw\n\
             echo 'INPUT(-lgcc)' > ~/.local/lib/mingw/libgcc_eh.a\n\
             export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS=\"-Lnative=$HOME/.local/lib/mingw\"\n\
             export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTDOCFLAGS=\"$CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS\"",
        )
    } else {
        failed(&message)
    }
}

fn go(wine: bool) -> io::Result<Check> {
    let dir = tempfile::tempdir()?;
    fs::write(
        dir.path().join("main.go"),
        format!("package main\n\nimport \"os\"\n\nfunc main() {{ os.Exit({CODE}) }}\n"),
    )?;
    let build = go_command(dir.path(), &["build", "-o", "probe.exe", "main.go"])?;
    if !build.status.success() {
        return Ok(Err(failed(&String::from_utf8_lossy(&build.stderr))));
    }
    if wine {
        // `go run` has an exit code of its own and prints the program's.
        let run = go_command(dir.path(), &["run", "main.go"])?;
        let expected = format!("exit status {CODE}");
        if !String::from_utf8_lossy(&run.stderr).contains(&expected) {
            return Ok(Err(missing(
                "builds Windows programs but does not run them",
                "Put an executable file go_windows_amd64_exec into your PATH:\n\
                 #!/bin/sh\n\
                 exec env -u GOOS -u GOARCH -u CGO_ENABLED crossbin run \"$@\"",
            )));
        }
    }
    Ok(Ok(success(wine)))
}

fn go_command(dir: &Path, args: &[&str]) -> io::Result<Output> {
    output(
        Command::new("go")
            .args(args)
            .current_dir(dir)
            .env("GOOS", "windows")
            .env("GOARCH", "amd64")
            .env("CGO_ENABLED", "0"),
    )
}

fn output(command: &mut Command) -> io::Result<Output> {
    command.stdin(Stdio::null()).output()
}

fn success(wine: bool) -> String {
    let done = if wine { "builds and runs" } else { "builds" };
    format!("{done} Windows programs")
}
