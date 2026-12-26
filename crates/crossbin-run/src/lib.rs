// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#![doc = include_str!("../README.md")]
#![warn(missing_docs)]

mod darling;
mod wine;

use std::{
    env,
    ffi::OsString,
    fmt,
    fs::{self, File},
    io,
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

use crossbin_check::{Format, Identity, identify};

/// Where to find the emulators and where to keep their files.
#[derive(Debug, Clone)]
pub struct Runner {
    /// The program `wine`, if there is one.
    pub wine: Option<PathBuf>,
    /// The program `darling`, if there is one.
    pub darling: Option<PathBuf>,
    /// The directory that holds one environment per emulator version.
    pub state: PathBuf,
    /// Hides the Visual C++ runtimes that Wine brings along from Windows
    /// programs, as a newly installed Windows does not have them.
    pub fresh: bool,
}

/// How a program ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// By itself, with this exit code.
    Exited(i32),
    /// By this signal.
    Signaled(i32),
    /// It took too long and was ended.
    TimedOut,
}

/// Why a program could not be started.
#[derive(Debug)]
pub enum Error {
    /// This file could not be used.
    Io(PathBuf, io::Error),
    /// The file is not a program.
    NotABinary(PathBuf),
    /// The emulator that this binary needs is not installed.
    Missing(&'static str),
    /// The emulator is there but cannot run this kind of binary.
    Unsupported(String),
    /// Setting up the emulator's prefix failed.
    Setup(&'static str, String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(path, e) => write!(f, "{}: {e}", path.display()),
            Self::NotABinary(path) => write!(
                f,
                "{}: not a Windows, macOS or Linux binary",
                path.display()
            ),
            Self::Missing(name) => {
                write!(f, "{name} is needed for this but was not found")
            }
            Self::Unsupported(why) => f.write_str(why),
            Self::Setup(name, output) => {
                write!(f, "{name} could not be set up:\n{}", output.trim_end())
            }
        }
    }
}

impl std::error::Error for Error {}

/// Attaches the path to an I/O error.
fn at(path: &Path) -> impl FnOnce(io::Error) -> Error + '_ {
    move |e| Error::Io(path.to_owned(), e)
}

impl Runner {
    /// Looks for emulators in `PATH`. State goes to `$CROSSBIN_HOME`, or else
    /// into the user's cache directory.
    pub fn from_env() -> Self {
        let absolute = |name| {
            env::var_os(name)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
        };
        let state = absolute("CROSSBIN_HOME")
            .or_else(|| absolute("XDG_CACHE_HOME").map(|dir| dir.join("crossbin")))
            .or_else(|| absolute("HOME").map(|dir| dir.join(".cache/crossbin")))
            .unwrap_or_else(|| env::temp_dir().join("crossbin"));
        Self {
            wine: find("wine"),
            darling: find("darling")
                .or_else(|| Some(PathBuf::from("/opt/darling/bin/darling")).filter(|p| p.exists())),
            state,
            fresh: false,
        }
    }

    /// Runs `program` and waits for it. Input and output are passed through.
    pub fn run(
        &self,
        program: &Path,
        args: &[OsString],
        timeout: Option<Duration>,
    ) -> Result<Outcome, Error> {
        // Emulators have their own idea of the current directory.
        let program = &program.canonicalize().map_err(at(program))?;
        let data = fs::read(program).map_err(at(program))?;
        let identity = identify(&data).ok_or_else(|| Error::NotABinary(program.clone()))?;
        drop(data);
        let mut command = self.command(program, &identity)?;
        command.args(args);
        wait(&mut command, timeout).map_err(at(program))
    }

    fn command(&self, program: &Path, identity: &Identity) -> Result<Command, Error> {
        match identity.format {
            Format::Pe => {
                let wine = self.wine.as_deref().ok_or(Error::Missing("Wine"))?;
                wine::command(wine, &self.state, self.fresh, program, identity)
            }
            Format::MachO => {
                let darling = self.darling.as_deref().ok_or(Error::Missing("Darling"))?;
                darling::command(darling, &self.state, program, identity)
            }
            Format::Elf => Ok(Command::new(program)),
        }
    }

    /// Name and version, or the reason it is unavailable, for each emulator.
    pub fn describe(&self) -> Vec<(&'static str, Result<String, Error>)> {
        vec![
            (
                "Wine",
                self.wine
                    .as_deref()
                    .ok_or(Error::Missing("Wine"))
                    .and_then(|wine| Ok(format!("{} at {}", wine::version(wine)?, wine.display()))),
            ),
            (
                "Darling",
                self.darling
                    .as_deref()
                    .ok_or(Error::Missing("Darling"))
                    .map(|darling| {
                        let arches = darling::arches(darling).join(", ");
                        format!("runs {arches} at {}", darling.display())
                    }),
            ),
        ]
    }

    /// Stops whatever the emulators keep running in Crossbin's own prefixes.
    pub fn stop(&self) -> Result<(), Error> {
        if let Some(wine) = &self.wine {
            wine::stop(wine, &self.state)?;
        }
        if let Some(darling) = &self.darling {
            darling::stop(darling, &self.state)?;
        }
        Ok(())
    }
}

fn find(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

fn wait(command: &mut Command, timeout: Option<Duration>) -> io::Result<Outcome> {
    let mut child = command.spawn()?;
    let Some(timeout) = timeout else {
        return child.wait().map(outcome);
    };
    let deadline = Instant::now() + timeout;
    let mut pause = Duration::from_millis(1);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(outcome(status));
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            child.kill()?;
            child.wait()?;
            return Ok(Outcome::TimedOut);
        }
        // Back off, so that short programs return at once and long ones cost nothing.
        thread::sleep(pause.min(left));
        pause = (pause * 2).min(Duration::from_millis(50));
    }
}

fn outcome(status: ExitStatus) -> Outcome {
    match (status.code(), status.signal()) {
        (Some(code), _) => Outcome::Exited(code),
        (None, signal) => Outcome::Signaled(signal.unwrap_or(0)),
    }
}

/// Runs a command whose output is of no interest. Discarding it, rather than
/// capturing it, matters: see [`prepare`].
fn silently(command: &mut Command) -> io::Result<ExitStatus> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
}

/// Far more than any setup needs, even on a slow disk.
const SETUP_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// Creates a prefix by running `setup`, unless it is complete already. Test
/// runners start many programs at once, so only one of them may do it while
/// the others wait.
///
/// `homes` is the directory in the prefix that holds the users' home directories.
fn prepare(
    prefix: &Path,
    name: &'static str,
    mut setup: Command,
    homes: &str,
) -> Result<(), Error> {
    let ready = prefix.join(".crossbin-ready");
    if ready.exists() {
        return Ok(());
    }
    fs::create_dir_all(prefix).map_err(at(prefix))?;
    let lock_path = beside(prefix, "lock");
    let lock = File::create(&lock_path).map_err(at(&lock_path))?;
    lock.lock().map_err(at(&lock_path))?;
    if ready.exists() {
        return Ok(());
    }
    eprintln!("crossbin: setting up {name}, only needed once ...");
    // Not a pipe: the emulators leave servers running that inherit it, and
    // reading it to the end would wait for them.
    let log_path = beside(prefix, "log");
    let log = File::create(&log_path).map_err(at(&log_path))?;
    setup
        // Wine would announce the update in a window. The variables have to be
        // empty: without WAYLAND_DISPLAY, programs try the default display.
        .env("DISPLAY", "")
        .env("WAYLAND_DISPLAY", "")
        .stdin(Stdio::null())
        .stdout(log.try_clone().map_err(at(&log_path))?)
        .stderr(log);
    match wait(&mut setup, Some(SETUP_TIMEOUT)).map_err(at(prefix))? {
        Outcome::Exited(0) => {
            detach(&prefix.join(homes)).map_err(at(prefix))?;
            fs::write(&ready, "").map_err(at(&ready))
        }
        failure => {
            let log = fs::read(&log_path).unwrap_or_default();
            let log = String::from_utf8_lossy(&log);
            Err(Error::Setup(name, format!("{log}{failure:?}")))
        }
    }
}

/// Replaces links to directories outside the prefix with empty directories.
///
/// The emulators link folders such as Documents to the user's real ones, where
/// a test that tidies up after itself would delete the user's files.
fn detach(dir: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        // Does not follow links, unlike `Path::is_dir`.
        let kind = entry.file_type()?;
        if kind.is_dir() {
            detach(&path)?;
        } else if kind.is_symlink() && fs::read_link(&path)?.is_absolute() {
            fs::remove_file(&path)?;
            fs::create_dir(&path)?;
        }
    }
    Ok(())
}

/// `with_extension` would cut `wine-11.0` down to `wine-11`.
fn beside(prefix: &Path, extension: &str) -> PathBuf {
    let mut path = prefix.as_os_str().to_owned();
    path.push(".");
    path.push(extension);
    path.into()
}
