# Crossbin

Check and run Windows and macOS binaries on Linux, whatever language they were
written in.

Cross-compilers can build for Windows and macOS from Linux. Crossbin covers the
next step: finding out whether the result works.

```console
$ crossbin check --min-macos 11.0 target/dist/
target/dist/tool.exe (x86_64): will not run everywhere
  error: needs vcruntime140.dll: the Visual C++ runtime, which a fresh Windows installation does not have (win-vc-runtime)
    help: link it statically (Rust: -C target-feature=+crt-static, MSVC: /MT) or ship the redistributable

$ crossbin run --timeout 60 tests.exe --verbose
```

**Status: early.** The command line and the JSON output may still change.

## Installing

Crossbin runs on Linux and needs Rust 1.89 or newer to build:

```sh
cargo install --locked crossbin
```

Running programs also takes [Wine](https://www.winehq.org) for Windows and
[Darling](https://www.darlinghq.org) for macOS. `crossbin check` needs neither.

## `crossbin doctor`

It shows what this machine still lacks and how to get it:

```console
$ crossbin doctor
ok       Wine: wine-11.22 (Staging) at /usr/bin/wine
missing  Cargo: no standard library for Windows
           rustup target add x86_64-pc-windows-gnu
ok       Go: builds and runs Windows programs
```

To find out, it builds and runs a small Windows program with Cargo and with Go,
if they are installed. It does not change any settings, but the first run sets up
Wine, and Go keeps what it has compiled in its cache. For macOS it only looks for
Darling. It exits with 1 if there is neither Wine nor Darling.

## `crossbin check`

Reads binaries without running them, so it works for every architecture and
needs no emulator, virtual machine or SDK.

Give it a binary, a package (`.whl`, `.gem`, `.jar`, `.zip`, `.tar.gz`), or a
directory with any of these, such as all files of a release. It looks at a package
as a whole:

- Plugins find the DLLs that lie next to the program.
- Python and Java bring the Visual C++ runtime along for their libraries. Ruby does
  not, so a gem that needs it only works by chance.
- A binary that needs a much newer macOS than the others was probably built without
  `MACOSX_DEPLOYMENT_TARGET`. A Python wheel must keep what its name promises.

| Rule | Finds |
|---|---|
| `win-vc-runtime`, `win-debug-runtime`, `win-mingw-runtime` | compiler runtimes that a fresh Windows lacks |
| `win-host-runtime` | nothing wrong: runtimes that come with Python, Java or PHP |
| `win-unknown-dll` | DLLs that are neither shipped nor known to be part of Windows |
| `win-api-too-new` | functions documented only for a Windows newer than `--min-windows` |
| `win-subsystem-version` | a declared minimum newer than `--min-windows` |
| `mac-min-version`, `mac-no-version` | a declared minimum newer than `--min-macos`, the name of the wheel or the other binaries, or none |
| `mac-foreign-dylib`, `mac-missing-dylib` | libraries that exist only on the build machine, or were not shipped |
| `mac-unsigned` | arm64 code without the signature that Apple silicon insists on |

Questions a report cannot answer are listed as "not checked". A clean report
means that none of these problems were found, not that the program works.

Exit codes: 0 without errors, 1 with errors, 2 if a file could not be checked.
Use `--format json` in scripts.

## `crossbin run`

Runs Windows binaries through Wine and macOS binaries through Darling, and
passes on their output and exit code. A timeout gives 124; 125 means that the
program could not be started.

**Missing runtimes:** Wine has its own versions of the Visual C++ runtimes, so
programs start there that fail on a newly installed Windows. `crossbin run --fresh`
hides them and names the DLL that is missing. GitHub's Windows runners have these
runtimes, too, and hide the same mistakes.

Emulator files live in `~/.cache/crossbin` (or `$CROSSBIN_HOME`), one environment
per emulator version. `~/.wine` and `~/.darling` are never touched, and folders
such as Documents and Desktop are empty ones inside that environment, not yours.
The first run sets the environment up, which takes from under a minute to
several minutes on a slow disk.

**This is not a sandbox.** Programs can still reach all your files through drive
`Z:` in Wine and `/Volumes/SystemRoot` in Darling. Run code that you do not trust
in a container or a virtual machine.

| Binary | Runs on x86-64 Linux through | |
|---|---|---|
| Windows x86-64, i386 | Wine | x86-64 tested with Wine 11.22 and with Ubuntu's Wine 10.0 |
| macOS x86-64 | Darling | tested with the nightly of 2026-12-21 |
| macOS arm64 | not yet | that nightly rejects it |
| Windows arm64 | not possible with Wine | |

`tools/darling.Containerfile` builds a container with Darling that needs no
special privileges.

### From `go test`

Go looks for a program with a fixed name when it has to run a foreign binary.
Put this into your `PATH` as `go_windows_amd64_exec`, and make it executable:

```sh
#!/bin/sh
exec env -u GOOS -u GOARCH -u CGO_ENABLED crossbin run --timeout 600 "$@"
```

Without `env -u`, the tests would see the settings for the compiler.

Then `GOOS=windows go test ./...` works on Linux. For macOS, name it
`go_darwin_amd64_exec`.

### From Cargo

```sh
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER="crossbin run"
cargo test --target x86_64-pc-windows-gnu
```

### Line endings

Git for Windows usually changes line endings to CRLF when it checks out files.
Tests that compare files can fail because of that, and Wine does not show it. To
try it, test a second copy:

```sh
git clone -c core.autocrlf=true . ../project-crlf
```

### Programs that tests call

Many tests for Windows expect `sh` or `echo`, which Git for Windows brings along
on GitHub's runners. Wine has neither. Put Windows versions of them, for example
from [busybox-w32](https://frippery.org/busybox/), into a directory and name it
in `WINEPATH`:

```sh
export WINEPATH='Z:\home\me\windows-tools'
```

## What a pass means

Emulators differ from the systems they imitate. A failure under Wine or Darling
is worth looking at; a pass does not prove that the real system behaves the
same. Keep a run on real Windows and macOS before each release.

In December 2026 we ran the Windows tests of ten projects with Wine 11.22, at
commits that had passed on real Windows:

| Project | Passed | Failed | Reasons |
|---|---|---|---|
| ripgrep | 1360 | 0 | |
| fd | 273 | 0 | |
| hyperfine | 126 | 0 | needs `echo` |
| flock | 16 | 0 | |
| Task | 831 | 1 | symbolic links |
| Ninja | 447 | 3 | invalid and very long file names |
| tempfile | 108 | 2 | deleted files that are still open |
| just | 2530 | 65 | mostly no `cygpath`, PowerShell or real `bash` |
| gopsutil | 98 | 22 | details about processors, processes and memory |
| fsnotify | 88 | 20 | watching subdirectories, symbolic links |

We also put ten fixed Windows bugs back into six of these projects. The tests
found eight of them every time, one only sometimes and one never.

Do not rely on Wine for code that watches directories, follows symbolic links,
inspects the system, or compares the times of files made in quick succession.

## Contributing to Wine and Darling

**Do not submit code from this repository to Wine.** Parts of it were written
with an AI model, and
[Wine does not accept such code](https://gitlab.winehq.org/wine/wine/-/wikis/Clean-Room-Guidelines).
Reports about behaviour are a different matter, but tests and patches for Wine
have to be written by a person.
[Darling's rules](https://github.com/darlinghq/darling/blob/master/AGENTS.md)
allow AI assistance if the contributor understands and can explain every line.

For the same reason Crossbin only looks at what a program can observe: output,
exit codes, files. It must not trace or disassemble Microsoft's or Apple's code.

## Building

```sh
cargo build --release   # needs Rust 1.89
cargo test
```

`crates/crossbin-check/data/win32-api-versions.tsv` is generated; see
`tools/win-api-versions`. It is derived from Microsoft's `windows-bindgen`
crate (MIT OR Apache-2.0).

## Releasing

1. Set the new version in `Cargo.toml` (it is there three times), run
   `cargo check`, and give the version a date in `CHANGELOG.md`.
2. Push that to `main`.
3. Push a signed tag:

   ```sh
   git tag -s v0.2.0 -m "Crossbin 0.2.0" && git push origin v0.2.0
   ```

GitHub does the rest: it checks the signature against
`.github/allowed_signers`, runs all tests, publishes the packages on crates.io,
installs the result, and creates the release with the changelog's text.

## Licence

Crossbin is under the [Mozilla Public License 2.0](LICENSE). You can use it for
software under any licence and build it into other programs, closed ones included.
If you distribute changed versions of its files, those files stay under the MPL.

The Windows API data in `crates/crossbin-check/data` comes from Microsoft and is
under the [MIT licence](crates/crossbin-check/data/LICENSE-MICROSOFT).
