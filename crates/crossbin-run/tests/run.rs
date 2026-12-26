// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Runs shell scripts that stand in for Wine and Darling.

use std::{
    env,
    ffi::OsString,
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

use crossbin_run::{Error, Outcome, Runner};
use tempfile::TempDir;

/// Just enough of a header to be recognised.
fn windows_program(machine: u16) -> Vec<u8> {
    let mut file = vec![0; 0x200];
    file[..2].copy_from_slice(b"MZ");
    file[0x3c] = 0x40;
    file[0x40..0x44].copy_from_slice(b"PE\0\0");
    file[0x44..0x46].copy_from_slice(&machine.to_le_bytes());
    file[0x54..0x56].copy_from_slice(&240u16.to_le_bytes());
    file[0x58..0x5a].copy_from_slice(&0x20bu16.to_le_bytes());
    file[0x58 + 108..0x58 + 112].copy_from_slice(&16u32.to_le_bytes());
    file
}

fn mac_program(cpu: u32) -> Vec<u8> {
    let words = [0xfeed_facf, cpu, 0, 2, 0, 0, 0, 0];
    words.map(u32::to_le_bytes).concat()
}

struct Setup {
    dir: TempDir,
    runner: Runner,
}

impl Setup {
    /// `wine` and `darling` are the bodies of the scripts.
    fn new(wine: &str, darling: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let script = |name: &str, body: &str| {
            let path = dir.path().join(name);
            fs::write(dir.path().join(format!("{name}.body")), body).unwrap();
            let stub = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake-emulator.sh");
            symlink(stub, &path).unwrap();
            Some(path)
        };
        // Without arguments it starts a server or fails if there is one already.
        let start = r#"[ $# = 0 ] && { [ -e "$(dirname "$0")/stopped" ]; exit; }"#;
        script("wineserver", &format!("{start}\n{LOG}\nsleep 20 &\nexit 1"));
        let runner = Runner {
            wine: script(
                "wine",
                &format!("[ \"$1\" = --version ] && echo 'wine-11.0 (Test)' && exit\n{wine}"),
            ),
            darling: script("darling", darling),
            state: dir.path().join("state"),
            fresh: false,
        };
        Self { dir, runner }
    }

    fn write(&self, name: &str, data: &[u8]) -> PathBuf {
        let path = self.dir.path().join(name);
        fs::write(&path, data).unwrap();
        path
    }

    fn log(&self) -> String {
        fs::read_to_string(self.dir.path().join("log")).unwrap_or_default()
    }

    fn run(&self, program: &Path, args: &[&str]) -> Result<Outcome, Error> {
        let args: Vec<OsString> = args.iter().map(OsString::from).collect();
        self.runner.run(program, &args, None)
    }
}

const LOG_INPUT: &str = r#"cat >> "$(dirname "$0")/log""#;
const LOG: &str = r#"echo "$@" >> "$(dirname "$0")/log""#;

#[test]
fn runs_windows_programs_in_a_private_prefix() {
    let setup = Setup::new(
        &format!(
            "{LOG}\n[ \"$1\" = wineboot ] && exit 0\necho \"$WINEPREFIX\" >> \"$(dirname \"$0\")/log\"\nexit 7"
        ),
        "",
    );
    let program = setup.write("a.exe", &windows_program(0x8664));
    let outcome = setup.run(&program, &["--flag", "two words"]).unwrap();
    assert_eq!(outcome, Outcome::Exited(7));
    let prefix = setup.runner.state.join("wine-11.0--Test");
    assert_eq!(
        setup.log(),
        format!(
            "wineboot --init\n{} --flag two words\n{}\n",
            program.display(),
            prefix.display()
        )
    );
}

#[test]
fn hides_the_runtimes_of_wine_from_the_program_only() {
    let mut setup = Setup::new(
        r#"echo "$1 $WINEDLLOVERRIDES" >> "$(dirname "$0")/log"; exit 0"#,
        "",
    );
    let program = setup.write("a.exe", &windows_program(0x8664));
    let hidden = |setup: &Setup| {
        setup.run(&program, &[]).unwrap();
        let log = setup.log();
        let (last, before) = log.lines().collect::<Vec<_>>().split_last().map_or_else(
            || panic!("nothing ran"),
            |(last, before)| ((*last).to_owned(), before.join("\n")),
        );
        assert!(!before.contains("vcruntime140"), "{before}");
        // The defaults still apply.
        assert!(last.contains("mshtml="), "{last}");
        last.contains(",vcruntime140,") && last.ends_with("=n")
    };
    assert!(!hidden(&setup));
    setup.runner.fresh = true;
    assert!(hidden(&setup));
}

#[test]
fn sets_a_prefix_up_only_once() {
    let setup = Setup::new(
        &format!("{LOG}\n[ \"$1\" = wineboot ] && sleep 0.2\nexit 0"),
        "",
    );
    let program = setup.write("a.exe", &windows_program(0x8664));
    thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| assert_eq!(setup.run(&program, &[]).unwrap(), Outcome::Exited(0)));
        }
    });
    assert_eq!(setup.log().matches("wineboot").count(), 1);
    assert_eq!(setup.log().lines().count(), 9);
}

#[test]
fn retries_after_a_failed_setup() {
    let setup = Setup::new("echo 'no space left' >&2; exit 1", "");
    let program = setup.write("a.exe", &windows_program(0x8664));
    for _ in 0..2 {
        match setup.run(&program, &[]) {
            Err(Error::Setup("Wine", output)) => assert!(output.contains("no space left")),
            other => panic!("{other:?}"),
        }
    }
}

/// Wine and Darling both leave servers behind that keep the output open.
#[test]
fn does_not_wait_for_servers_that_setup_leaves_behind() {
    let setup = Setup::new("[ \"$1\" = wineboot ] && sleep 20 &\nexit 0", "");
    let program = setup.write("a.exe", &windows_program(0x8664));
    let start = Instant::now();
    assert_eq!(setup.run(&program, &[]).unwrap(), Outcome::Exited(0));
    assert!(start.elapsed() < Duration::from_secs(5));
}

/// The first program after a pause starts Wine's servers. They would keep its
/// output open, and with it everyone who reads that to the end.
#[test]
fn keeps_the_programs_output_from_the_servers() {
    let setup = Setup::new(
        r#"first="$(dirname "$0")/first"
        output=$(readlink /proc/$$/fd/1)
        [ -e "$first" ] || echo "$output" > "$first""#,
        "",
    );
    let program = setup.write("a.exe", &windows_program(0x8664));
    setup.run(&program, &[]).unwrap();
    let first = setup.dir.path().join("first");
    fs::remove_file(&first).unwrap();
    setup.write("stopped", b"");
    setup.run(&program, &[]).unwrap();
    assert_eq!(fs::read_to_string(first).unwrap(), "/dev/null\n");
}

/// Wine links Documents and the like to the real ones.
#[test]
fn keeps_programs_away_from_the_users_folders() {
    let setup = Setup::new(
        r#"home="$(dirname "$0")/home"; users="$WINEPREFIX/drive_c/users"
        if [ "$1" = wineboot ]; then
            mkdir -p "$home" "$users/me/AppData" && touch "$home/thesis.odt"
            ln -s "$home" "$users/me/Documents" && ln -s "$home" "$users/me/AppData/Templates"
            ln -s me "$users/alias"
        else
            rm -rf "$users/me/Documents/"* "$users/me/AppData/Templates/"*
        fi"#,
        "",
    );
    let program = setup.write("a.exe", &windows_program(0x8664));
    assert_eq!(setup.run(&program, &[]).unwrap(), Outcome::Exited(0));
    assert!(setup.dir.path().join("home/thesis.odt").exists());
    let users = setup.runner.state.join("wine-11.0--Test/drive_c/users");
    for folder in ["me/Documents", "me/AppData/Templates"] {
        let kind = fs::symlink_metadata(users.join(folder))
            .unwrap()
            .file_type();
        assert!(kind.is_dir(), "{folder}");
    }
    // Links within the prefix are none of our business.
    assert!(users.join("alias").is_symlink());
}

/// Setting up must not open windows, but the programs themselves may.
#[test]
fn hides_the_desktop_from_the_setup_only() {
    let setup = Setup::new(
        &format!(
            "echo \"$1\" \"${{WAYLAND_DISPLAY-unset}}\" \"${{DISPLAY-unset}}\" | {LOG_INPUT}\nexit 0"
        ),
        "",
    );
    let program = setup.write("a.exe", &windows_program(0x8664));
    setup.run(&program, &[]).unwrap();
    let show = |name| env::var(name).unwrap_or_else(|_| "unset".into());
    let (wayland, x11) = (show("WAYLAND_DISPLAY"), show("DISPLAY"));
    let expected = format!("wineboot  \n{} {wayland} {x11}\n", program.display());
    assert_eq!(setup.log(), expected);
}

#[test]
fn stops_only_what_was_set_up() {
    let setup = Setup::new("exit 0", "");
    setup.runner.stop().unwrap();
    assert_eq!(setup.log(), "");
    let program = setup.write("a.exe", &windows_program(0x8664));
    setup.run(&program, &[]).unwrap();
    let start = Instant::now();
    setup.runner.stop().unwrap();
    assert_eq!(setup.log(), "-k\n");
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn asks_darling_which_cpus_it_can_run() {
    let darling = |emulators: &str| {
        format!(
            "[ \"$1\" = status ] && echo '{{\"image\": {{\"emulators\": [{emulators}]}}}}' && exit\n\
             {LOG}\n[ \"$1\" = exec ] && exit 3\nexit 0"
        )
    };
    const X86_64: u32 = 0x0100_0007;
    const ARM64: u32 = 0x0100_000c;
    let (own, other) = match std::env::consts::ARCH {
        "aarch64" => (ARM64, X86_64),
        _ => (X86_64, ARM64),
    };

    let setup = Setup::new("", &darling("\"ppc\""));
    let program = setup.write("own", &mac_program(own));
    assert_eq!(setup.run(&program, &["x"]).unwrap(), Outcome::Exited(3));
    assert_eq!(
        setup.log(),
        format!("shell true\nexec {} x\n", program.display())
    );
    let foreign = setup.write("foreign", &mac_program(other));
    match setup.run(&foreign, &[]) {
        Err(Error::Unsupported(why)) => assert!(why.contains("ppc"), "{why}"),
        result => panic!("{result:?}"),
    }

    // A Darling that can emulate the other CPU gets to do so.
    let setup = Setup::new("", &darling("\"x86_64\", \"arm64\""));
    let foreign = setup.write("foreign", &mac_program(other));
    assert_eq!(setup.run(&foreign, &[]).unwrap(), Outcome::Exited(3));
}

#[test]
fn reports_what_is_missing() {
    let mut setup = Setup::new("", "");
    setup.runner.wine = None;
    let program = setup.write("a.exe", &windows_program(0x8664));
    assert!(matches!(
        setup.run(&program, &[]),
        Err(Error::Missing("Wine"))
    ));
    let text = setup.write("notes.txt", b"hello");
    assert!(matches!(setup.run(&text, &[]), Err(Error::NotABinary(_))));
    let nowhere = setup.dir.path().join("nowhere");
    assert!(matches!(setup.run(&nowhere, &[]), Err(Error::Io(..))));
}

#[test]
#[cfg(target_arch = "x86_64")]
fn refuses_arm_programs_that_wine_cannot_run() {
    let setup = Setup::new("exit 0", "");
    let program = setup.write("a.exe", &windows_program(0xaa64));
    assert!(matches!(
        setup.run(&program, &[]),
        Err(Error::Unsupported(_))
    ));
}

#[test]
fn gives_up_after_the_timeout() {
    let setup = Setup::new("[ \"$1\" = wineboot ] && exit 0\nexec sleep 20", "");
    let program = setup.write("a.exe", &windows_program(0x8664));
    let start = Instant::now();
    let outcome = setup
        .runner
        .run(&program, &[], Some(Duration::from_millis(100)));
    assert_eq!(outcome.unwrap(), Outcome::TimedOut);
    assert!(start.elapsed() < Duration::from_secs(5));
}
