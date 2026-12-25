// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

use crossbin_check::Identity;

use crate::{Error, at, find, prepare, silently};

pub(crate) fn version(wine: &Path) -> Result<String, Error> {
    let output = Command::new(wine)
        .arg("--version")
        .output()
        .map_err(at(wine))?;
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// One prefix per version: Wine upgrades prefixes in place, and tests should
/// not depend on which version ran before.
fn prefix(wine: &Path, state: &Path) -> Result<PathBuf, Error> {
    let version: String = version(wine)?
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' {
                c
            } else {
                '-'
            }
        })
        .collect();
    Ok(state.join(version.trim_matches('-')))
}

pub(crate) fn command(
    wine: &Path,
    state: &Path,
    program: &Path,
    identity: &Identity,
) -> Result<Command, Error> {
    let arches = &identity.arches;
    if env::consts::ARCH == "x86_64" && arches.iter().any(|a| a.starts_with("arm")) {
        return Err(Error::Unsupported(format!(
            "Wine on x86_64 cannot run {} Windows binaries",
            arches.join("/")
        )));
    }
    let prefix = prefix(wine, state)?;
    let mut setup = base(wine, &prefix);
    setup.args(["wineboot", "--init"]);
    prepare(&prefix, "Wine", setup, "drive_c/users")?;
    let mut command = base(wine, &prefix);
    command.arg(program);
    Ok(command)
}

fn base(wine: &Path, prefix: &Path) -> Command {
    let mut command = Command::new(wine);
    command.env("WINEPREFIX", prefix);
    // Keep Wine's own chatter out of the test output, and never wait for a
    // person: no offers to install Mono or Gecko, no debugger after a crash.
    if env::var_os("WINEDEBUG").is_none() {
        command.env("WINEDEBUG", "-all");
    }
    if env::var_os("WINEDLLOVERRIDES").is_none() {
        command.env("WINEDLLOVERRIDES", "mscoree,mshtml=;winedbg.exe=d");
    }
    command
}

pub(crate) fn stop(wine: &Path, state: &Path) -> Result<(), Error> {
    let prefix = prefix(wine, state)?;
    // `wineboot --kill` would first start the servers that it is to stop.
    let server = Some(wine.with_file_name("wineserver"))
        .filter(|path| path.exists())
        .or_else(|| find("wineserver"))
        .ok_or(Error::Missing("wineserver"))?;
    if prefix.exists() {
        // Reports failure when nothing is running, which is just as well.
        silently(base(&server, &prefix).arg("-k")).map_err(at(&server))?;
    }
    Ok(())
}
