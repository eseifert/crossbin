# Reference

- [`crossbin check`](#crossbin-check)
- [Rules](#rules)
- [JSON output](#json-output)
- [`crossbin run`](#crossbin-run)
- [`crossbin doctor`](#crossbin-doctor)
- [`crossbin stop`](#crossbin-stop)
- [Environment variables](#environment-variables)
- [Files](#files)
- [Supported systems](#supported-systems)

`crossbin help` lists the commands, `crossbin help COMMAND` or `--help` explains one, and `crossbin --version` prints the version.

## `crossbin check`

```
crossbin check [OPTIONS] <PATHS>...
```

Finds reasons why binaries would not start on a user's computer. Nothing is executed.

| Argument or option | Meaning | Default |
|---|---|---|
| `<PATHS>...` | One or more files, packages or directories | |
| `--min-windows <VERSION>` | The oldest [Windows version](#windows-versions) that has to work, such as `8.1`, `10` or `10.0.17763` | `10.0.10240`, the first Windows 10 |
| `--min-macos <VERSION>` | The oldest macOS that has to work, such as `11.0`. For arm64, anything older counts as `11.0`, the first version for Apple silicon | what each file asks for |
| `--format <FORMAT>` | `text` for people, `json` for scripts | `text` |

| Exit code | Meaning |
|---|---|
| 0 | No errors. There may be [warnings](#rules) |
| 1 | At least one error |
| 2 | A file could not be read, a path contains no binaries, or the command line is wrong |

### What it reads

- **Windows** (`.exe`, `.dll`, `.pyd`, `.node` and so on) and **macOS** binaries (programs, `.dylib`, `.so`, `.bundle`), also universal ones. The content counts, not the name.
- **Packages:** `.whl`, `.jar`, `.zip`, `.gem`, `.tar.gz` and `.tgz`, also those of npm. Packages inside packages are not opened.
- **Directories** with any of these, including subdirectories. Other files, Linux binaries among them, are skipped. Symbolic links are not followed.

Not supported: installers, disk images (`.dmg`), other archives such as `.tar.xz` and `.7z`, object files, and static libraries. In directories they are skipped without a message. An installer that is a program, such as `setup.exe`, is checked like any other program, but not what is inside.

### How it judges a package

All loose files of a directory count as one package, and so do the contents of each archive.

- Windows programs find the DLLs in their own directory. Libraries also find those next to the programs of the package, as plugins do.
- Python extensions also find the DLLs in a directory `*.libs`, where [delvewheel](https://github.com/adang1345/delvewheel) puts them.
- macOS libraries can use the rpaths of the programs of the package.
- Extensions find what their host brings along: Python has `vcruntime140.dll` and `vcruntime140_1.dll`, Java and PHP also have `msvcp140.dll`. Ruby for Windows has none of them. Crossbin recognises extensions by the package (`.whl`, `.jar`, `.gem`) or by the host's DLL that they use, so check packages as they are, not unpacked.
- The macOS versions of libraries are compared with those of other files, see [`mac-min-version`](#mac-min-version).

### Windows versions

| Version | Name |
|---|---|
| `6.1` or `7` | Windows 7, Server 2008 R2 |
| `6.2` or `8` | Windows 8, Server 2012 |
| `6.3` or `8.1` | Windows 8.1, Server 2012 R2 |
| `10.0.10240` or `10` | Windows 10, first version |
| `10.0.14393` | Windows 10 1607, Server 2016 |
| `10.0.17763` | Windows 10 1809, Server 2019 |
| `10.0.19045` | Windows 10 22H2, the last version |
| `10.0.20348` | Server 2022 |
| `10.0.22000` or `11` | Windows 11, first version |
| `10.0.26100` | Windows 11 24H2, Server 2025 |

## Rules

Each finding has a rule and a severity:

- **error**: will not start, or not on every system that you asked for
- **warning**: may not start; the file alone cannot settle it
- **info**: worth knowing, nothing to do

What Windows loads only on first use (delay-loaded DLLs), and what macOS may leave out (weak libraries), gives a warning instead of an error.

### `win-vc-runtime`

*error.* The file needs a Visual C++ runtime such as `vcruntime140.dll` or `msvcp140.dll`. Windows does not have them until some program installs the "Visual C++ Redistributable".

Build the runtime into the file:

| Compiler | Setting |
|---|---|
| Rust | `-C target-feature=+crt-static`, see below |
| Visual C++ | `/MT` instead of `/MD` |
| CMake 3.15 or newer | `-DCMAKE_MSVC_RUNTIME_LIBRARY=MultiThreaded` |
| Meson | `-Db_vscrt=mt` |

For Rust, put this into `.cargo/config.toml` of your project. It only affects builds with Visual C++. Cargo ignores it if the variable `RUSTFLAGS` is set:

```toml
[target.'cfg(all(windows, target_env = "msvc"))']
rustflags = ["-C", "target-feature=+crt-static"]
```

Or ship the DLLs next to the program, or let your installer install the redistributable. For Python wheels, [delvewheel](https://github.com/adang1345/delvewheel) adds the DLLs.

### `win-debug-runtime`

*error.* The file needs the debug version of a runtime, such as `vcruntime140d.dll` or `ucrtbased.dll`. These exist only where Visual Studio is installed, and you may not ship them. Build in release mode, or remove the file if it got into the package by accident.

### `win-mingw-runtime`

*error.* The file needs a library of MinGW, such as `libstdc++-6.dll`, `libgcc_s_seh-1.dll` or `libwinpthread-1.dll`, which is not next to it. Link with `-static`, or ship the DLL.

### `win-host-runtime`

*info.* The file needs a runtime that comes with Python, Java or PHP. Nothing to do.

### `win-unknown-dll`

*warning.* The file needs a DLL that is neither in the package nor known as a part of Windows. Ship it, or ignore the warning if something else installs it, such as a driver.

### `win-api-too-new`

*error.* The file uses functions that Microsoft documents only for a newer Windows than `--min-windows`. If one of them is missing, Windows does not start the program at all. Raise `--min-windows` if you do not support older versions. Otherwise look the function up while the program runs, with `GetProcAddress`.

### `win-subsystem-version`

*error.* The file itself says that it needs a newer Windows than `--min-windows`. Windows refuses to start it on anything older. Lower the version with the linker's option `/SUBSYSTEM`, for example `/SUBSYSTEM:CONSOLE,10.0`.

### `mac-min-version`

The file asks for a certain version of macOS. This is

- an *error* if it is newer than `--min-macos`, or than the version in the name of a Python wheel (`macosx_11_0_arm64`)
- a *warning* if a library needs a newer version than the programs of its package. If there are none, it is compared with all files for the same architecture in the path that you gave. Only the first number counts, so 13.0 and 13.3 are the same
- a *warning* if it is the version of the SDK, and newer than macOS 11. Compilers choose that if nobody tells them another
- an *info* otherwise

With `--min-macos`, or a version in the name of a wheel, only that version counts, and there are no warnings. This is the most reliable way. Programs are not compared with each other.

Set the oldest version that you support when you build:

| Tool | Setting |
|---|---|
| Most compilers and build tools | environment variable `MACOSX_DEPLOYMENT_TARGET=11.0` |
| CMake | `-DCMAKE_OSX_DEPLOYMENT_TARGET=11.0` |
| Clang | `-mmacosx-version-min=11.0` |
| Go | Not possible. It depends on the version of Go: with 1.27, programs need macOS 13 |

### `mac-no-version`

*warning.* The file does not say which version of macOS it needs. Pass `-platform_version` or `-macosx_version_min` to the linker.

### `mac-foreign-dylib`

*error.* The file needs a library from a place such as `/opt/homebrew`, which exists only where somebody has installed that library. Link it statically, or ship it and change the path with `install_name_tool`. For Python wheels, [delocate](https://github.com/matthew-brett/delocate) does this.

### `mac-missing-dylib`

*error.* The file expects a library inside the package (`@rpath`, `@loader_path`, `@executable_path`), but it is not there. Ship it, and add an rpath such as `@executable_path/../lib`.

### `mac-unsigned`

*error.* The file contains arm64 code without a signature. Macs with Apple silicon refuse to run it. A signature without a certificate is enough: `codesign -s - FILE` on macOS, or [`rcodesign sign FILE`](https://github.com/indygreg/apple-platform-rs) on Linux. Sign last, because later changes to the file make the signature invalid.

Crossbin does not check whether an existing signature is valid. Such a signature lets the program start, but macOS still blocks it after a download, unless Apple has notarised it.

## JSON output

`--format json` prints a list with one entry for each binary:

```json
[
  {
    "path": "dist/mytool-1.0-windows-x64.zip/mytool-1.0/mytool.exe",
    "format": "pe",
    "arches": ["x86_64"],
    "toolchain": "rust",
    "findings": [
      {
        "rule": "win-vc-runtime",
        "severity": "error",
        "message": "needs vcruntime140.dll: the Visual C++ runtime, which a fresh Windows installation does not have",
        "help": "link it statically, or ship the DLL or the redistributable",
        "fix": {
          "toolchain": "rust",
          "how": "set this environment variable when building",
          "line": "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS=\"-C target-feature=+crt-static\""
        }
      }
    ],
    "not_checked": ["45 imported functions without a documented minimum Windows version"]
  }
]
```

| Field | Content |
|---|---|
| `path` | The file. For packages, the path of the package and the one inside it |
| `format` | `pe` for Windows, `macho` for macOS |
| `arches` | Architectures, such as `x86_64`, `i386`, `arm64`. Universal binaries have several |
| `toolchain` | What the file was made with, if Crossbin recognises it: `rust`, `go`, `mingw` or `visual-c++` |
| `findings` | Problems, errors first |
| `findings[].rule` | One of the [rules](#rules). Use this in scripts, not the message |
| `findings[].severity` | `error`, `warning` or `info` |
| `findings[].arch` | The architecture concerned, only for universal binaries |
| `findings[].message` | One sentence for people |
| `findings[].help` | What to do about it, if there is a hint |
| `findings[].fix` | A line to copy, if one solves the problem in most projects: `line` is the text, `how` says where it belongs, and `toolchain` is there if the line only fits one compiler |
| `not_checked` | Questions that the check could not answer |

Files that could not be read are not in the list. They are reported on the standard error output, and the exit code is 2.

## `crossbin run`

```
crossbin run [OPTIONS] <PROGRAM> [ARGS]...
```

Runs a Windows program through Wine or a macOS program through Darling. Linux programs are started directly, so scripts need not tell them apart.

| Argument or option | Meaning |
|---|---|
| `<PROGRAM>` | The path of the program. `PATH` is not searched. Scripts such as `.bat` cannot be run |
| `[ARGS]...` | Everything after the program is passed on to it unchanged |
| `--timeout <SECONDS>` | End the program after this time. Programs that it has started may go on; `crossbin stop` ends them |
| `--fresh` | Hide the Visual C++ runtimes that Wine brings along, as a newly installed Windows does not have them. Only for Windows programs |

Options for Crossbin have to come before the program.

Input, output, the current directory and environment variables are passed on.

| Exit code | Meaning |
|---|---|
| 124 | The time was up |
| 125 | The program could not be started, for example because Wine is missing |
| 128 + *n* | Signal *n* ended the program |
| 2 | The command line is wrong, or the program's own exit code |
| any other | The exit code of the program. Wine itself uses 53 if a DLL is missing |

Linux only keeps the lowest 8 bits of an exit code. A crash on Windows with 0xC0000005 becomes 5, and 256 becomes 0.

The first run for each version of Wine or Darling creates an environment, which takes from under a minute to several minutes on a slow disk. If several programs start at once, the others wait for it.

## `crossbin doctor`

Shows what this computer has and lacks, one line each, with instructions:

```console
$ crossbin doctor
ok       Wine: wine-11.22 (Staging) at /usr/bin/wine
missing  Darling: not found
           Install Darling to run macOS programs, see https://www.darlinghq.org.
           This builds a container with it:
           https://github.com/eseifert/crossbin/blob/main/tools/darling.Containerfile
ok       Tools for tests: found sh and echo
missing  Cargo: no standard library for Windows
           rustup target add x86_64-pc-windows-gnu
ok       Go: builds and runs Windows programs
```

`missing` only matters if you need that part.

It looks for Wine, Darling, and Windows versions of `sh` and `echo`, which only some tests need. If Cargo or Go are installed, it builds and runs a small Windows program with them. It does not change any settings, but the first run sets up Wine, and Go keeps what it has compiled in its cache.

Exit code: 0 if there is Wine or Darling, otherwise 1. It has no options.

## `crossbin stop`

Wine and Darling keep running in the background for a while, so that the next program starts faster. This ends them in Crossbin's own environments. Your own Wine programs are not affected. It has no options.

Exit code: 0, or 1 if something went wrong.

## Environment variables

| Variable | Effect |
|---|---|
| `CROSSBIN_HOME` | Where to keep the environments, as an absolute path |
| `XDG_CACHE_HOME` | If `CROSSBIN_HOME` is not set, they are in `crossbin` below this directory |
| `PATH` | Where to find `wine` and `darling`. Darling is also found in `/opt/darling/bin` |
| `WINEPATH` | Wine: more directories with Windows programs, such as `Z:\home\me\tools` |
| `WINEDEBUG` | Wine: which messages to print. Crossbin sets `-all`, or with `--fresh` `-all,err+module`, unless you choose something else |
| `WINEDLLOVERRIDES` | Wine: which DLLs to use. Crossbin turns off offers to install Mono and Gecko, and the debugger, unless you set this |
| `WINESERVER` | Wine: the server, if it is in an unusual place |
| `DARLING_NONROOT`, `DARLING_ROOTLESS` | Darling: how to work without special rights. Crossbin chooses the first if necessary |

`WINEPREFIX` and `DPREFIX` have no effect, as Crossbin uses environments of its own.

## Files

Everything is in `~/.cache/crossbin`, unless one of the variables above says otherwise. There is one environment for each version of Wine and Darling, with a `.log` file about its creation. You can delete all of it after `crossbin stop`.

`~/.wine` and `~/.darling` are never touched.

## Supported systems

Crossbin itself runs on Linux.

| Binary | `check` | `run` on x86-64 Linux |
|---|---|---|
| Windows x86-64 | yes | with Wine; tested with 11.22 and with 10.0 of Debian and Ubuntu |
| Windows i386 | yes | with Wine, not tested by us |
| Windows arm64 | yes | no |
| macOS x86-64 | yes | with Darling, tested with nightly builds of December 2026 |
| macOS arm64 | yes | no |

The library [`crossbin-check`](https://docs.rs/crossbin-check) also works on Windows.
