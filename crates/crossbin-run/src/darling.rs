// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::{
    env, fs,
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::UNIX_EPOCH,
};

use crossbin_check::Identity;

use crate::{Error, at, prepare, silently};

/// The CPU types that this Darling can run on this machine.
pub(crate) fn arches(darling: &Path) -> Vec<String> {
    let mut arches = vec![match env::consts::ARCH {
        "aarch64" => "arm64".to_owned(),
        arch => arch.to_owned(),
    }];
    let status = Command::new(darling)
        .args(["status", "--json"])
        .stderr(Stdio::null())
        .output()
        .ok()
        .and_then(|output| serde_json::from_slice::<serde_json::Value>(&output.stdout).ok());
    let emulated = status
        .as_ref()
        .and_then(|status| status["image"]["emulators"].as_array());
    for arch in emulated.into_iter().flatten().filter_map(|a| a.as_str()) {
        if !arches.iter().any(|known| known == arch) {
            arches.push(arch.to_owned());
        }
    }
    arches
}

/// One prefix per build: a prefix holds a copy of the system image.
fn prefix(darling: &Path, state: &Path) -> Result<PathBuf, Error> {
    let build = fs::metadata(darling)
        .and_then(|metadata| metadata.modified())
        .map_err(at(darling))?
        .duration_since(UNIX_EPOCH)
        .map_or(0, |age| age.as_secs());
    Ok(state.join(format!("darling-{build}")))
}

pub(crate) fn command(
    darling: &Path,
    state: &Path,
    program: &Path,
    identity: &Identity,
) -> Result<Command, Error> {
    let supported = arches(darling);
    if !identity.arches.iter().any(|arch| supported.contains(arch)) {
        return Err(Error::Unsupported(format!(
            "this Darling runs {}, but the binary is {} only",
            supported.join(", "),
            identity.arches.join(", ")
        )));
    }
    let prefix = prefix(darling, state)?;
    let mut setup = base(darling, &prefix);
    setup.args(["shell", "true"]);
    prepare(&prefix, "Darling", setup, "Users")?;
    let mut command = base(darling, &prefix);
    command.arg("exec").arg(program);
    Ok(command)
}

fn base(darling: &Path, prefix: &Path) -> Command {
    let mut command = Command::new(darling);
    command.env("DPREFIX", prefix);
    // Without its setuid bit the launcher needs to be told to work unprivileged.
    let privileged =
        fs::metadata(darling).is_ok_and(|m| m.uid() == 0 && m.permissions().mode() & 0o4000 != 0);
    let chosen = ["DARLING_ROOTLESS", "DARLING_NONROOT"]
        .iter()
        .any(|name| env::var_os(name).is_some());
    if !privileged && !chosen {
        command.env("DARLING_NONROOT", "1");
    }
    command
}

pub(crate) fn stop(darling: &Path, state: &Path) -> Result<(), Error> {
    let prefix = prefix(darling, state)?;
    if prefix.exists() {
        silently(base(darling, &prefix).arg("shutdown")).map_err(at(darling))?;
    }
    Ok(())
}
