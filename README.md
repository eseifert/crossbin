# Crossbin

[![State of the CI](https://github.com/eseifert/crossbin/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/eseifert/crossbin/actions/workflows/ci.yml) [![Version on crates.io](https://img.shields.io/crates/v/crossbin)](https://crates.io/crates/crossbin) [![Licence: MPL-2.0](https://img.shields.io/crates/l/crossbin)](https://github.com/eseifert/crossbin/blob/main/LICENSE) [![Documentation on crossbin.org](https://img.shields.io/badge/docs-crossbin.org-006960)](https://crossbin.org/docs/)

**Find out what would keep your programs from starting on Windows, macOS and other people's Linux, and run their tests on Linux.**

You build programs, libraries or packages for others. Compiling them is only the first half. Crossbin tells you why the result would not start on somebody else's computer. On Linux, it also runs Windows and macOS programs, or their tests, through [Wine](https://www.winehq.org) or [Darling](https://www.darlinghq.org).

It looks at finished files, so it does not matter whether they were written in Rust, Go, C, C++ or anything else that produces native code, or which system built them.

```console
$ crossbin check --min-macos 11.0 dist
dist: 6 binaries, 4 will not run everywhere
  error: needs vcruntime140.dll: the Visual C++ runtime, which a fresh Windows installation does not have (win-vc-runtime)
    in mytool-1.0-windows-x64.zip/mytool-1.0/mytool.exe, mytool-1.0-x64-mingw-ucrt.gem/lib/mytool/mytool.dll
    help: link it statically, or ship the DLL or the redistributable
    fix for Rust: set this environment variable when building
      CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS="-C target-feature=+crt-static"
  error: needs glibc 2.34, but 2.28 has to work (linux-glibc-too-new)
    in mytool-1.0-linux-x64.tar.gz/mytool-1.0/mytool
    help: build it on a system with an old glibc; newer ones run it, too
    fix for Rust: with https://github.com/rust-cross/cargo-zigbuild
      cargo zigbuild --release --target x86_64-unknown-linux-gnu.2.28
  error: requires macOS 26.0, but 11.0 has to work (mac-min-version)
    in php_mytool-1.0-macos-arm64.tgz/mytool.so
    help: choose the oldest version when building
    fix: set this environment variable when building
      MACOSX_DEPLOYMENT_TARGET="11.0"
  info: needs vcruntime140.dll, which Python for Windows brings along (win-host-runtime)
    in mytool-1.0-py3-none-win_amd64.whl/mytool/mytool.dll
  assumed: has to work on Windows 10.0.17763 and later (--min-windows)
  assumed: has to work with glibc 2.28 and later, unless the package promises something else (--min-glibc)
  not checked: 109 imported functions without a documented minimum Windows version
  not checked: whether the oldest macOS version has every system function it uses, apart from C++
```

`not checked` names what Crossbin could not find out. It is not a mistake in your files.

Tests rarely find the errors above, because the computer that builds has the missing files. GitHub's Windows machines, for example, have the Visual C++ runtime installed, and a new Linux has a new C library.

Crossbin recognises programs made with Rust, Go, Visual C++ and MinGW, and prints the line that solves the problem in most projects. You decide where it belongs. `crossbin explain win-vc-runtime` tells more.

## What it does

| Command | |
|---|---|
| `crossbin check` | Reads binaries and packages without running them, and reports what would keep them from starting. Needs neither Wine nor Darling. |
| `crossbin compare` | Tells what got worse since the last release, for example that a program needs a newer macOS or glibc than before. |
| `crossbin explain` | Explains a problem that `check` has found, and how to solve it. |
| `crossbin run` | Runs a Windows or macOS program like a Linux one, with its output and exit code. `cargo test`, `go test`, CTest and Meson can use it to run your tests. |
| `crossbin doctor` | Shows whether Wine and Darling are there, and whether Cargo and Go can build and run Windows programs. If not, it tells what to do. |
| `crossbin stop` | Ends what Wine and Darling keep running in the background. |

`crossbin check` finds:

- DLLs that Windows does not have, such as the runtimes of Visual C++ and MinGW
- other DLLs that are neither in the package nor known as part of Windows, as a warning
- Windows functions and macOS versions that are newer than what you want to support
- programs for Linux that need a newer C or C++ library than older distributions have, or a system with musl or Nix
- macOS and Linux libraries that exist only on the build machine, for example from Homebrew
- libraries in the package that do not fit: for another processor, from another version, or older than the compiler
- programs for Linux that only start on newer processors, often because of the computer that built them
- packages and programs whose name promises another processor than they are for, as a warning
- programs that nobody can start after unpacking, because the package does not mark them as executable
- Qt programs without the plugin that they need to start
- macOS files without a signature, or changed after they were signed, which Macs with Apple silicon refuse to run
- macOS apps of which only the program is signed, which macOS calls damaged, as a warning
- macOS programs that may not load one of their libraries, because another team has signed it
- Linux libraries that new versions of glibc, or ARM systems with large memory pages, refuse to load

It opens `.zip`, `.whl`, `.gem`, `.jar`, `.nupkg`, `.vsix`, `.deb`, `.rpm`, `.AppImage`, `.msi`, `.dmg` and `.7z` files and all common kinds of `.tar`, looks into installers made with NSIS and programs made with PyInstaller, and knows what Python, Java and PHP bring along for their extensions.

## What it does not do

- **It does not prove that a program works.** A clean report means that none of the problems above were found.
- **It does not replace the real systems.** Wine and Darling behave differently in places, see [How far to trust the results](https://github.com/eseifert/crossbin/blob/main/docs/accuracy.md). Test on the real systems before a release.
- **It does not compile, and does not change your files.** It works with whatever compiler you use.
- **It is not a sandbox.** Programs that you run can reach all your files.
- **It does not tell whether Windows and macOS trust your program.** macOS blocks downloaded programs that Apple has not notarised, and Windows may warn about unknown publishers.
- **It does not open every installer and disk image.** In a directory, it skips files such as `.pkg` and some kinds of `.dmg` and says so. Of a `setup.exe` made with Inno Setup, it only checks the installer itself. Unpack them first.
- **It cannot run everything.** Windows programs for x86-64 work well. Running macOS programs for Intel is an experiment, as Darling is far from complete. Programs for arm64 can only be checked.

## Installing

Crossbin is a single program. On Linux, this downloads it to `~/.local/bin`:

```sh
curl -sSfL https://github.com/eseifert/crossbin/releases/latest/download/crossbin-x86_64-unknown-linux-musl.tar.gz |
  tar -xz -C ~/.local/bin crossbin
```

For ARM processors, replace `x86_64` with `aarch64`. The download also contains manual pages. To install them, run the command again with `~/.local/share man` instead of `~/.local/bin crossbin`. Then `man crossbin` shows the first one. If your system sets `MANPATH`, as Gentoo does, add `~/.local/share/man` to it.

On macOS, use `aarch64-apple-darwin`, or `x86_64-apple-darwin` for Intel, and a directory in your `PATH`:

```sh
curl -sSfL https://github.com/eseifert/crossbin/releases/latest/download/crossbin-aarch64-apple-darwin.tar.gz |
  sudo tar -xz -C /usr/local/bin crossbin
```

On Windows, this puts `crossbin.exe` into the current directory:

```powershell
curl.exe -sSfLO https://github.com/eseifert/crossbin/releases/latest/download/crossbin-x86_64-pc-windows-msvc.zip
tar -xf crossbin-x86_64-pc-windows-msvc.zip crossbin.exe
```

The programs are not signed with a certificate of Apple or Microsoft. If you download them with a browser, these systems may refuse to start them.

The [releases](https://github.com/eseifert/crossbin/releases) also have checksums and [signatures](https://github.com/eseifert/crossbin/tree/main/packaging). Or use one of these:

| With | Command |
|---|---|
| [Rust](https://rustup.rs) 1.89 or newer | `cargo install --locked crossbin` |
| [cargo-binstall](https://github.com/cargo-bins/cargo-binstall), which only downloads it | `cargo binstall crossbin` |
| [Nix](https://nixos.org) with flakes | `nix profile add github:eseifert/crossbin` |
| Gentoo | [a live ebuild](https://github.com/eseifert/crossbin/tree/main/packaging#gentoo) |

If you want to package Crossbin for others, see [what packagers need to know](https://github.com/eseifert/crossbin/tree/main/packaging).

That is all for `crossbin check`. To run Windows programs on Linux, install Wine from your distribution. For macOS programs, the guide describes [a container with Darling](https://github.com/eseifert/crossbin/blob/main/docs/guide.md#run-macos-programs). Then `crossbin doctor` tells you whether anything is missing.

## First steps

Take a small C++ program and compile it for Windows, here with the compiler from the package `g++-mingw-w64-x86-64` of Debian and Ubuntu:

```console
$ cat hello.cpp
#include <iostream>
int main() { std::cout << "Hello from Windows\n"; }

$ x86_64-w64-mingw32-g++ hello.cpp -o hello.exe
$ crossbin check hello.exe
hello.exe (x86_64): will not run everywhere
  error: needs libstdc++-6.dll: a MinGW runtime library that is not next to the binary (win-mingw-runtime)
    help: link it statically, or ship the DLL
    fix for MinGW: link with -static; many build systems take it from this variable
      LDFLAGS="-static"
  assumed: has to work on Windows 10.0.17763 and later (--min-windows)
  not checked: 26 imported functions without a documented minimum Windows version
```

The compiler did not complain, but the program would not start on any normal Windows. Follow the advice, here directly on the command line, and it does:

```console
$ x86_64-w64-mingw32-g++ -static hello.cpp -o hello.exe
$ crossbin check hello.exe
hello.exe (x86_64): no problems found
  assumed: has to work on Windows 10.0.17763 and later (--min-windows)
  not checked: 84 imported functions without a documented minimum Windows version

$ crossbin run hello.exe
Hello from Windows
```

The first `crossbin run` sets up Wine, which takes from under a minute to several minutes on a slow disk. Your own `~/.wine` is not touched.

## In GitHub Actions

Put this step after the ones that build your files, here into the directory `dist`:

```yaml
- uses: eseifert/crossbin@v0.8.0
  with:
    path: dist
```

If a file would not start on other computers, the job fails, and the page of the workflow run says why. This works on Linux, Windows and macOS. The [guide](https://github.com/eseifert/crossbin/blob/main/docs/guide.md#let-github-or-gitlab-check-every-build) has a whole job for releases, and shows how GitHub can keep a list of the problems. The [reference](https://github.com/eseifert/crossbin/blob/main/docs/reference.md#github-action) lists all inputs.

## Common tasks

The guide has complete examples for each:

- [Check a release before you publish it](https://github.com/eseifert/crossbin/blob/main/docs/guide.md#check-a-release-before-you-publish-it)
- [Let GitHub or GitLab check every build](https://github.com/eseifert/crossbin/blob/main/docs/guide.md#let-github-or-gitlab-check-every-build)
- [Run your tests as Windows programs](https://github.com/eseifert/crossbin/blob/main/docs/guide.md#run-your-tests-as-windows-programs) with Cargo, Go, CMake or Meson
- [Test a Python wheel for Windows](https://github.com/eseifert/crossbin/blob/main/docs/guide.md#test-a-python-wheel-for-windows)
- [Try a program on a newly installed Windows](https://github.com/eseifert/crossbin/blob/main/docs/guide.md#try-a-program-on-a-newly-installed-windows)
- [Run macOS programs](https://github.com/eseifert/crossbin/blob/main/docs/guide.md#run-macos-programs)
- [Use the results in scripts](https://github.com/eseifert/crossbin/blob/main/docs/guide.md#use-the-results-in-scripts)

## Documentation

[crossbin.org](https://crossbin.org) shows the documentation of the last release, with a page for each problem that Crossbin finds. The files on GitHub may already describe the next one:

- [Guide](https://github.com/eseifert/crossbin/blob/main/docs/guide.md): how to do common tasks, and what to do when something goes wrong
- [Reference](https://github.com/eseifert/crossbin/blob/main/docs/reference.md): all commands, options, rules, exit codes, environment variables and the JSON output
- [For AI coding agents](https://github.com/eseifert/crossbin/blob/main/docs/guide.md#use-crossbin-with-an-ai-coding-agent): a skill that you can install with `npx skills add eseifert/crossbin`
- [How far to trust the results](https://github.com/eseifert/crossbin/blob/main/docs/accuracy.md): where Wine and Windows differ, measured with ten projects
- [Changelog](https://github.com/eseifert/crossbin/blob/main/CHANGELOG.md)

`crossbin help` and `crossbin help check` show a summary in the terminal.

Rust programs can use the same checks through the libraries [`crossbin-check`](https://docs.rs/crossbin-check) and [`crossbin-run`](https://docs.rs/crossbin-run).

## Status

Crossbin is young. The command line, the JSON output and the libraries may still change between versions; the changelog tells what did. Please [report](https://github.com/eseifert/crossbin/issues) false alarms and problems that it misses.

To help, see [Contributing](https://github.com/eseifert/crossbin/blob/main/CONTRIBUTING.md).

## Licence

Crossbin is under the [Mozilla Public License 2.0](https://github.com/eseifert/crossbin/blob/main/LICENSE). You can use it for software under any licence and build it into other programs, closed ones included. If you distribute changed versions of its files, those files stay under the MPL.

The Windows API data comes from Microsoft and is under the [MIT licence](https://github.com/eseifert/crossbin/blob/main/crates/crossbin-check/data/LICENSE-MICROSOFT). The data about the C++ library of macOS comes from LLVM and is under the [Apache License 2.0 with LLVM exceptions](https://github.com/eseifert/crossbin/blob/main/crates/crossbin-check/data/LICENSE-LLVM).

The program also contains crates by others, the standard library of Rust and, on Linux, musl. Their licences are in the files `LICENSE-*` of each download, and in `/usr/share/doc/crossbin` of the container image.
