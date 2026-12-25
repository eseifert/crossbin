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

## `crossbin check`

Reads binaries without running them, so it works for every architecture and
needs no emulator, virtual machine or SDK.

| Rule | Finds |
|---|---|
| `win-vc-runtime`, `win-debug-runtime`, `win-mingw-runtime` | compiler runtimes that a fresh Windows lacks |
| `win-unknown-dll` | DLLs that are neither shipped nor known to be part of Windows |
| `win-api-too-new` | functions documented only for a Windows newer than `--min-windows` |
| `win-subsystem-version` | a declared minimum newer than `--min-windows` |
| `mac-min-version`, `mac-no-version` | a declared minimum newer than `--min-macos`, or none |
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
| Windows x86-64, i386 | Wine | x86-64 tested with Wine 11.22 |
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
exec crossbin run --timeout 600 "$@"
```

Then `GOOS=windows go test ./...` works on Linux. For macOS, name it
`go_darwin_amd64_exec`.

### From Cargo

Not tried yet, but Cargo has a setting for this:

```sh
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER="crossbin run"
cargo test --target x86_64-pc-windows-gnu
```

## What a pass means

Emulators differ from the systems they imitate. A failure under Wine or Darling
is worth looking at; a pass does not prove that the real system behaves the
same. Keep a run on real Windows and macOS before each release.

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

## Licence

Crossbin is under the [Mozilla Public License 2.0](LICENSE). You can use it for
software under any licence and build it into other programs, closed ones included.
If you distribute changed versions of its files, those files stay under the MPL.

The Windows API data in `crates/crossbin-check/data` comes from Microsoft and is
under the [MIT licence](crates/crossbin-check/data/LICENSE-MICROSOFT).
