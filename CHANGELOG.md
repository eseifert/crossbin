# Changelog

Versions follow [Semantic Versioning](https://semver.org). Before 1.0, a new minor version may change the command line, the JSON output and the libraries.

## Unreleased

- `crossbin check --format sarif` writes a report in SARIF, which GitHub shows under "Security", and which other programs can compare with the last one.
- In the report for GitLab, known problems no longer count as new after a new version in the name of a package or library.
- **Changed:** because of this, GitLab shows all known problems once as solved and as new.
- The library `crossbin-check` has the new function `Finding::identity`, for tools that compare reports.
- The guide shows how GitHub can keep a list of the problems under "Security".
- **Changed:** the GitHub action checks the signature of its download, and fails on runners without `gh` 2.70 or newer. Those of GitHub have it.
- From this version on, nobody can change the files or the tag of a release on GitHub after it is published.
- The explanations of 20 rules quote the messages of Windows, macOS and Linux, or quote them more exactly, so that a search for a message finds the rule.
- Errors in left-over copies of a macOS library, such as `libfoo.dylib` beside `libfoo.1.dylib`, are only warnings if nothing loads them. Before, they counted as needed by a program.
- **Changed:** `mac-min-version` only warns if a file needs a newer macOS than `Info.plist` or the name of a wheel says. The main program of an app and `--min-macos` still give errors.
- `crossbin check` and `compare` open `.7z` files and installers made with NSIS, as those of Tauri and electron-builder. Before, they had to be unpacked first.
- New rule `win-cpu-too-new`, and `linux-cpu-too-new` finds more: programs in Go that were built with `GOAMD64=v3` stop on processors without AVX2.
- `linux-page-size` finds programs for arm64 whose jemalloc gives up on computers with larger memory pages, such as the Raspberry Pi 5.
- `linux-page-size` finds libraries that `strip` has damaged, so that no system can load them.
- **Changed:** `mac-missing-dylib` only warns about files that no program links, such as plugins. It did so for Windows and Linux before.
- `crossbin check --omit-accepted` does not list the problems that `crossbin.toml` accepts. The guide uses this for GitHub's list of problems, which no longer needs `jq`.
- The explanations of `mac-unsigned` and `mac-broken-signature` say that tests on GitHub's Macs do not notice these problems.

## 0.8.0 (2026-12-31)

- `crossbin check` and `compare` open disk images for macOS (`.dmg`), with few exceptions. Before, they had to be unpacked first.
- New rule `linux-cpu-too-new`: glibc refuses to load a file on older processors. Many programs built on GitHub's `ubuntu-latest` need AVX2 since November 2026, mostly without intention.
- New rules `linux-not-executable` and `mac-not-executable`: nobody can start a program after unpacking, because its package lost the mark for this.
- New rule `mac-library-validation`: a program with the hardened runtime needs a library that another team has signed, so macOS refuses to load it.
- New rule `mac-unsealed-app`: macOS says that an app is damaged, because only its main program is signed.
- `mac-api-too-new` finds programs that need a library of Swift from a newer macOS than they ask for, such as `libswiftCompatibilitySpan.dylib`.
- `linux-missing-library` also warns if a package has a library only under another name than a program looks for, as without the link `libfoo.so.1`.
- `crossbin check` warns if a name promises another processor than the program is for, as in `tool-linux-arm64.tar.gz` with a program for x86-64.
- `crossbin check` no longer says that there are no binaries if it could not open a package.
- `crossbin check` skips files for iOS and similar systems. Before, it judged them like those for macOS.
- `crossbin check` finds libraries that a package only has behind a link to a directory, as apps made with cx_Freeze do. Before, it reported them as missing.
- `crossbin check` and `compare` no longer call a package compressed with Zstandard damaged because it is inside another package.
- `crossbin check` and `compare` skip static libraries for macOS with several processors, as they do with others. Before, they called them damaged.
- The downloads and the container image contain the licences of everything that is part of the program.

## 0.7.0 (2026-12-30)

- `crossbin check` and `compare` open `.msi` installers, and know which DLLs these put into the system directories of Windows.
- `crossbin check` and `compare` look into programs that PyInstaller makes with `--onefile`, and check Python and all libraries inside.
- `crossbin check` knows where Linux programs made with PyInstaller look for their libraries, and no longer lists this as not checked.
- `crossbin check` no longer reports a library of the package as missing if a Linux file names it with `$ORIGIN`, as the Python in Hatch does.
- `crossbin check` and `compare` need less memory for large programs for Windows and Linux, often less than half.
- Small hostile binaries in which thousands of entries lead to the same list can no longer keep `crossbin` busy for minutes, or make it need gigabytes.
- `crossbin check` and `compare` give up on packages whose names need more than 256 MB of memory.
- `crossbin check` and `compare` give up on packages whose files look for libraries millions of times, instead of searching for minutes.
- The downloads for Linux are smaller.
- **Changed:** `Gap` of the library `crossbin-check` has the new variant `InstallerRuntime`.

## 0.6.0 (2026-12-29)

- `crossbin check`, `compare` and `explain` also work on Windows and macOS. `run`, `doctor` and `stop` are still only for Linux.
- There are downloads for Windows on x86-64, and for macOS on ARM and Intel processors.
- `crossbin check` and `compare` open `.rpm` files, and know which libraries and which glibc these ask for.
- `crossbin check` finds programs in `.tar.gz` files that `tar` on macOS stored without their long runs of zeros. It missed them before, mostly without saying so.
- `crossbin check` says if a program is packed with UPX, which hides what the program needs. Before, the report looked clean.
- `crossbin check` also says if a program made with PyInstaller has its libraries inside, which it does not look at.
- In folders that PyInstaller 6 makes for Windows, `crossbin check` no longer reports DLLs as missing that are in `_internal`.
- `mac-missing-dylib` is only a warning if something outside of the package may have loaded the library before, as PyTorch does for its extensions.
- The GitHub action also works on runners with Windows and macOS.
- The guide shows how to check releases in GoReleaser, dist, cibuildwheel and maturin before they are published.
- There are manual pages for all commands and for `crossbin.toml`. The downloads for Linux and macOS contain them.
- There is a flake for Nix, a live ebuild for Gentoo, and a page for everybody who wants to package Crossbin.
- On Windows, the library `crossbin-check` writes paths with `/` like on the other systems.
- **Changed:** `Gap` of the library `crossbin-check` has the new variants `Upx` and `PyInstaller`, and `DebianLibraries` is now called `DependencyLibraries`.

## 0.5.0 (2026-12-29)

- New command `crossbin compare OLD NEW`: tells which files need newer systems than in the last release, which problems are new, and which systems, processors and packages are gone.
- `crossbin check` and `crossbin compare` read the oldest systems that have to work from `crossbin.toml` in the current directory, or from the file that `--config` names.
- `[[accept]]` in `crossbin.toml` accepts a known problem, everywhere or only for certain files or a library. It needs a reason, and the report still shows it.
- `crossbin check --contains macos-arm64`, or `contains` in `crossbin.toml`, fails if there is nothing for a system.
- `crossbin check` begins with the problems of programs and of the libraries that they need, and names these programs. Libraries that no program links come last.
- `--format json` says in `needs` what each file needs from the computer, in `role` whether it is a program, and in `programs` which programs link a library.
- `crossbin check --min-windows 6.0` no longer reports functions that Windows Vista has, and neither does `5.1` for those of Windows XP.
- `mac-missing-dylib` also finds missing libraries if a program in the package has the rpath `/usr/lib/swift`.
- The library `crossbin-check` has the new function `compare`.
- **Changed:** `Report` of the library `crossbin-check` has the new fields `needs` and `role`.

## 0.4.0 (2026-12-28)

- **Changed:** `crossbin check` also checks programs and libraries for Linux, which it skipped before. New rules `linux-glibc-too-new` and `linux-libstdcxx-too-new`: a file needs a newer glibc or C++ library than the oldest systems have. `--min-glibc`, or `min-glibc` in the GitHub action, sets the version, and the default is 2.28. If few functions need that version, the report names them. `linux-wrong-library`: a library in the package does not have a version that is needed.
- New rules `linux-missing-library` and `linux-foreign-library`: a file for Linux needs a library that is not in the package and has other names on other distributions, or that is only on the computer that built it.
- New rules `linux-foreign-interpreter` and `linux-needs-musl`: a program for Linux only starts on systems with Nix, Guix or Conda, or only on those with musl, such as Alpine Linux.
- New rule `linux-needs-fuse2`: an AppImage was made with an old runtime, which does not start on new distributions such as Ubuntu 24.04.
- New rules `linux-executable-stack` and `linux-page-size`: new versions of glibc refuse to load a library, or ARM systems with large memory pages do.
- New rule `linux-missing-qt-plugin`: a program for Linux lacks the plugin that Qt needs for windows.
- **Changed:** `--format json` prints an object instead of a list. The list is now in `files`, so a script needs `.files[]` instead of `.[]`. `assumed` says which oldest systems the check took for granted, as the text does, and `version` is the version of the format.
- **Changed:** `--format json` also lists files that could not be checked, such as damaged ones or packages that have to be unpacked first. They have no `format`, and the reason is in `not_checked`. The text says how many there are, and the summary for GitHub names them.
- **Changed:** The skill for AI coding agents is now called `check-release-binaries`, because it also covers Linux. If you have installed it, remove `check-windows-and-macos-binaries` and install it again with `npx skills add eseifert/crossbin`.
- **Changed:** `Options` of the library `crossbin-check` has a new field `min_glibc`, `Finding` has `functions`, `Error` has `TooLarge`, and `Gap` can no longer be copied without `clone`.
- New rule `win-missing-assembly`: the manifest of a program names a side-by-side assembly that is not there.
- New rule `win-old-common-controls`: a program uses a function such as `TaskDialogIndirect`, but its manifest does not ask for the version of `comctl32.dll` that has it.
- New rule `mac-api-too-new`: a file uses a part of the C++ library, such as `std::pmr`, that the oldest macOS it is meant for does not have.
- `crossbin check` opens packages inside packages, such as the `.jar` files in a `.zip` or the wheels in the download of a CI job. It stops if a package unpacks to much more than real ones do.
- `crossbin check` also opens `.tar`, `.tar.xz`, `.tar.zst`, `.tar.bz2`, `.nupkg`, `.vsix`, `.deb` and `.AppImage` files. The version of glibc that a `.deb` file asks for has to be enough for its programs.
- `crossbin check` finds the DLLs of side-by-side assemblies, which are directories with a manifest that a program names in its own manifest. Blender, for example, got more than a hundred false errors.
- `crossbin check` no longer takes Windows files for damaged if a tool such as delvewheel has moved the names of DLLs to another place in the file.
- `crossbin check` has fewer false alarms: Node modules may use `node.exe`, Windows files inside a macOS app are left out, and a missing macOS library is only a warning if the package alone cannot settle it.
- `crossbin check` leaves out the Windows launchers of setuptools if a package brings Python along, and says so after `not checked`. They were the only errors in the Linux packages of Blender and FreeCAD.
- `crossbin check` recognises macOS libraries whose file has another name than the one that they give themselves, as in the packages of LWJGL. They got false errors of the rule `mac-missing-dylib`.
- Names from the files that were checked can no longer do harm: lines to copy have them in quotes if a shell could take them for something else, and characters that control a terminal are printed as `\u{1b}`, for example. Neither can they give commands to GitHub Actions.
- `crossbin check` gives up on files that would need endless time or memory because they name thousands of libraries, or because all their entries point to the same long name.
- The message for files over 1 GB in packages says that the package has to be unpacked first. It called them damaged.
- `crossbin check` says after `not checked` if it could not compare functions with those of the libraries, because a list in the file is damaged or too long.
- `crossbin check` is much faster for packages with thousands of programs and libraries, because the time no longer grows with the square of their number.
- `crossbin check` needs up to a quarter less memory for packages with large libraries.
- The downloads contain the licences of the data that Crossbin is built with.

## 0.3.1 (2026-12-27)

- Every release now has downloads for Linux on x86-64 and ARM, so nobody has to compile Crossbin. `gh attestation verify FILE --repo eseifert/crossbin` proves that GitHub has built them from this repository.
- New GitHub action: `uses: eseifert/crossbin@v0.3.1` checks your files in one step.
- New template for GitLab CI, `ci/gitlab.yml`, with a job that does the same.
- New container image `ghcr.io/eseifert/crossbin` with Wine and MinGW, to run Windows tests in CI on Linux.
- New [skill](https://github.com/eseifert/crossbin/blob/v0.3.1/skills/check-windows-and-macos-binaries/SKILL.md) that teaches AI coding agents to check, run and test with Crossbin. `npx skills add eseifert/crossbin` installs it.
- `crossbin check` recognises programs made with Rust, Go, Visual C++ and MinGW, and prints a line to copy that solves the problem. The JSON output has it in `fix`, and the compiler in `toolchain`.
- `crossbin explain` prints what a rule finds and how to solve the problem.
- `crossbin check` tells which versions of Windows and macOS it assumes if you do not name them.
- `crossbin check` tells which packages it skips because they have to be unpacked first, such as `.dmg` and `.msi`, and that it does not see the files in an installer.
- `crossbin check --ignore RULE` leaves out what a rule finds, and `--strict` fails for warnings, too.
- `crossbin check --format github` adds notes and a summary to the results of GitHub Actions, and `--format gitlab` makes a code quality report. `--output FILE` writes a report to a file, while the text is still on the screen.
- `crossbin check` no longer fails with an error message if a program such as `head` stops reading its output.
- `crossbin check` reports files in a macOS app that need a newer macOS than its `Info.plist` promises.
- New rule `mac-duplicate-rpath`: macOS 15 and later refuse files that contain the same rpath twice.
- New rule `mac-broken-signature`: a macOS file was changed after it was signed.
- New rules `win-missing-function`, `win-wrong-architecture` and `mac-missing-symbol`: a library in the package does not fit the files that need it.
- New rules `win-missing-qt-plugin` and `mac-missing-qt-plugin`: a program with Qt lacks the plugin without which it does not start.
- New rule `win-old-vc-runtime`: the `msvcp140.dll` in a package is older than the compiler, which makes some programs crash.
- If a macOS library is in the package, but not where a file looks for it, `crossbin check` prints the command that corrects the path.
- `crossbin check` ignores the parts of universal macOS libraries that no program of the package uses, and knows more DLLs of Windows, such as `lz32.dll`.
- **Changed:** Without `--min-windows`, `crossbin check` now assumes Windows 10 1809 (`10.0.17763`) instead of the first Windows 10 of 2015, which Microsoft no longer supports. Every program with Qt 6 got errors before. To get the old behaviour, use `--min-windows 10`.
- `crossbin check` no longer suggests linking `vcomp140.dll` statically, which is not possible.

## 0.3.0 (2026-12-27)

The same program as 0.3.1, but only on crates.io. Its release stopped before the downloads, the GitHub action and the container image were available.

## 0.2.0 (2026-12-26)

- `crossbin check` reads packages (`.whl`, `.gem`, `.jar`, `.zip`, `.tar.gz`), also inside directories.
- `crossbin check` judges a package as a whole: plugins find the DLLs next to the program, and libraries for Python, Java and PHP may use the runtimes that these bring along. DLLs that delvewheel adds to a wheel count as shipped.
- `crossbin check` notices binaries that need a newer macOS than the others or than the name of their wheel promises.
- `crossbin check` lists a problem that many files share only once. The JSON output still has every file.
- `crossbin run --fresh` hides the Visual C++ runtimes of Wine, as a newly installed Windows does not have them.
- `crossbin check --min-windows` understands `7`, `8`, `8.1`, `10` and `11`. It used to report functions of Windows 8.1 with `6.3`, and those of Windows 10 with `10`.
- `crossbin check --min-macos` with versions before 11.0 no longer reports arm64 binaries that need 11.0, as nothing older exists for Apple silicon.
- `crossbin check` skips object files and debug symbols for macOS. It used to report that their signature is missing.
- `crossbin doctor`: the advice for MinGW compilers without `libgcc_eh` also covers documentation tests.
- New documentation: a guide with examples for common tasks, a reference of all options and rules, and examples in `--help`.
- The container for Darling uses the newest build unless you choose one. Before, the address stopped working after 7 days.
- Libraries: `check_all` is new, `Report::not_checked` holds values of the type `Gap`, and `Runner` has a field `fresh`.

## 0.1.0 (2026-12-25)

The first release.

- `crossbin check` finds out without running a program what would keep it from starting on a user's machine: missing runtimes and libraries, Windows functions and macOS versions that are too new, and missing signatures.
- `crossbin run` runs Windows programs through Wine and macOS programs through Darling, in environments of their own, and passes on the exit code. It works as a runner for `cargo test` and `go test`.
- `crossbin doctor` shows what a machine lacks to build and test for Windows and macOS.
- `crossbin stop` ends the background processes of Wine and Darling.
- The libraries `crossbin-check` and `crossbin-run` offer the same to other Rust programs.
