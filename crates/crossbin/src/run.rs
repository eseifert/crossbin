// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The commands `run` and `stop`.

use std::{ffi::OsString, path::Path, process::ExitCode, time::Duration};

use crossbin_run::{Outcome, Runner};

const TIMED_OUT: u8 = 124;
const NOT_STARTED: u8 = 125;

pub fn run(program: &Path, args: &[OsString], timeout: Option<u64>, fresh: bool) -> ExitCode {
    let runner = Runner {
        fresh,
        ..Runner::from_env()
    };
    match runner.run(program, args, timeout.map(Duration::from_secs)) {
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
    }
}

pub fn stop() -> ExitCode {
    match Runner::from_env().stop() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("crossbin: {e}");
            ExitCode::FAILURE
        }
    }
}
