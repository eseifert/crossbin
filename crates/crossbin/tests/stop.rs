// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

#![cfg(target_os = "linux")]

use std::{fs, os::unix::fs::symlink, process::Command};

/// Some distributions keep `wineserver` neither beside `wine` nor in `PATH`.
#[test]
fn finds_the_server_by_its_variable() {
    let dir = tempfile::tempdir().unwrap();
    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let stub = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../crossbin-run/tests/fake-emulator.sh"
    );
    symlink(stub, dir.path().join("wine")).unwrap();
    fs::write(dir.path().join("wine.body"), "echo wine-11.0").unwrap();
    let server = elsewhere.join("server");
    symlink(stub, &server).unwrap();
    fs::write(elsewhere.join("server.body"), "echo \"$@\" > \"$0.log\"").unwrap();
    fs::create_dir_all(dir.path().join("state/wine-11.0")).unwrap();

    let status = Command::new(env!("CARGO_BIN_EXE_crossbin"))
        .arg("stop")
        .env_clear()
        .env("PATH", dir.path())
        .env("CROSSBIN_HOME", dir.path().join("state"))
        .env("WINESERVER", &server)
        .status()
        .unwrap();
    assert!(status.success());
    let log = fs::read_to_string(elsewhere.join("server.log")).unwrap();
    assert_eq!(log, "-k\n");
}
