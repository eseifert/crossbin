# Reference

- [`crossbin check`](#crossbin-check)
- [Rules](#rules)
- [JSON output](#json-output)
- [Reports for GitHub and GitLab](#reports-for-github-and-gitlab)
- [Reports in SARIF](#reports-in-sarif)
- [GitHub action](#github-action)
- [`crossbin compare`](#crossbin-compare)
- [`crossbin explain`](#crossbin-explain)
- [`crossbin run`](#crossbin-run)
- [`crossbin doctor`](#crossbin-doctor)
- [`crossbin stop`](#crossbin-stop)
- [`crossbin.toml`](#crossbintoml)
- [Environment variables](#environment-variables)
- [Files](#files)
- [Container image](#container-image)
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
| `--min-windows <VERSION>` | The oldest [Windows version](#windows-versions) that has to work, such as `8.1`, `10` or `10.0.17763` | `10.0.17763`, Windows 10 1809. It is the oldest version that Microsoft still supports as usual ([until January 2029](https://learn.microsoft.com/en-us/lifecycle/products/windows-10-enterprise-ltsc-2019)) |
| `--min-macos <VERSION>` | The oldest macOS that has to work, such as `11.0`. For arm64, anything older counts as `11.0`, the first version for Apple silicon | what each file asks for |
| `--min-glibc <VERSION>` | The oldest version of the GNU C library that has to work on Linux, such as `2.35`. [Distributions and their versions](../crates/crossbin-check/RULES.md#linux-glibc-too-new) | what the name of a Python wheel or the dependencies of a `.deb` or `.rpm` file promise, or else `2.28`, which RHEL 8 has until 2029 |
| `--config <FILE>` | Read the [settings of the project](#crossbintoml) from this file | `crossbin.toml` in the current directory, if there is one |
| `--ignore <RULE>` | Leave out what this [rule](#rules) finds. Can be used several times | |
| `--contains <SYSTEM>` | Fail if there is nothing for this [system](#complete-releases), such as `windows-x86_64` or `macos-arm64`. Can be used several times | `contains` in `crossbin.toml` |
| `--strict` | Exit with 1 for warnings, too | |
| `--omit-accepted` | Do not list the problems that `crossbin.toml` [accepts](#exceptions) | |
| `--format <FORMAT>` | `text` for people and AI agents, [`json`](#json-output) for scripts, [`github`](#reports-for-github-and-gitlab) or [`gitlab`](#reports-for-github-and-gitlab) for their pages, [`sarif`](#reports-in-sarif) for other programs that compare reports | `text` |
| `--output <FILE>` | Write the report to this file, and the text to the screen | the report goes to the screen |

| Exit code | Meaning |
|---|---|
| 0 | No errors. There may be [warnings](#rules) |
| 1 | At least one error, or with `--strict` a warning, or a [system](#complete-releases) is missing |
| 2 | A file could not be read, a path contains no binaries, or the command line is wrong |

### What it reads

- **Windows** (`.exe`, `.dll`, `.pyd`, `.node` and so on) and **macOS** binaries (programs, `.dylib`, `.so`, `.bundle`), also universal ones. The content counts, not the name.
- **Linux** programs and libraries, for all common processors.
- **Packages:** `.zip`, `.whl`, `.gem`, `.jar`, `.nupkg`, `.vsix`, `.deb`, `.rpm`, `.AppImage`, `.msi`, `.dmg`, `.7z`, `.tar`, `.tar.gz` (`.tgz`, also those of npm), `.tar.xz` (`.txz`), `.tar.zst` (`.tzst`) and `.tar.bz2` (`.tbz2`). Packages inside packages are opened, too, up to three levels deep. Of the AppImages, Crossbin opens those with a SquashFS image, which most have, of the `.rpm` files all but very old ones, which are packed with LZMA, and of the `.dmg` files those with the file systems APFS and HFS+, unless they are encrypted or packed with the very old compression ADC. Of the `.7z` files, it opens those without a password, except for the compression PPMd, which is for texts.
- **Installers made with [NSIS](https://nsis.sourceforge.io)**, as those of [Tauri](https://tauri.app) and [electron-builder](https://www.electron.build), and programs for Windows that 7-Zip has made from an archive.
- **Programs made with [PyInstaller](https://pyinstaller.org)**, also with `--onefile`, which puts Python and all libraries into the program.
- **Directories** with any of these, including subdirectories. Other files are skipped. Symbolic links are not followed.

Other installers, such as those made with Inno Setup, and other disk images have to be unpacked first. In directories and packages, Crossbin skips them and lists them on the standard error output, without changing the exit code. If Crossbin cannot open an installer that is a program, such as `setup.exe`, it checks the installer like any other program, with a line `not checked` for the files inside it.

Sometimes, Crossbin cannot see what a program needs. Then the report has a line `not checked`, and `needs` in the JSON output is empty:

- [UPX](https://upx.github.io) packs the whole program. Check it before you pack it.
- A program made with PyInstaller can use the libraries inside of another one, if its `.spec` file has a `MERGE`. Also, its list of files can be damaged. Check the folder that PyInstaller makes with `--onedir`.

Object files, static libraries, files that only contain debug symbols, and those for iOS and other systems of Apple are skipped without a message. Files for Android and the BSD systems have the same format as those for Linux. Crossbin does not judge them, and says so with a line `not checked`.

### How it judges a package

All loose files of a directory count as one package, and so do the contents of each archive.

- Windows programs find the DLLs in their own directory. Libraries also find those next to the programs of the package, as plugins do.
- If the manifest of a Windows program names a [side-by-side assembly](https://learn.microsoft.com/en-us/windows/win32/sbscs/about-side-by-side-assemblies-) of the package, the program and its libraries also find the DLLs that the assembly lists.
- An `.msi` file shows where its files are after the installation, without the directory for all programs or with its short name, such as `PFiles64`. Every program finds the DLLs that the installer puts into the system directories, which are called `SystemFolder` and `System64Folder`. If the runtime of Visual C++ is missing, but the conditions or actions of the installer mention it, the report has a line `not checked` instead of an error. What only the installer itself runs is not checked. If some files are not in the `.msi` file but next to it, Crossbin lists it as skipped.
- An installer made with NSIS shows its files as the script puts them into the directory of the program. Other directories have the names from the script, such as `$PLUGINSDIR` for what only the installer itself needs. Programs find the DLLs in `$SYSDIR`. If the script mentions the runtime of Visual C++, for example because it downloads it, a line `not checked` takes the place of the error here, too.
- Python extensions also find the DLLs in a directory `*.libs`, where [delvewheel](https://github.com/adang1345/delvewheel) puts them.
- Programs made with PyInstaller tell the system to look for libraries in the folder that comes with them, which is mostly called `_internal`. With `--onefile`, the files inside of the program count as a package of their own, and it tells the system to look at the top of it.
- macOS libraries can use the rpaths of the programs of the package.
- Linux files find libraries through their rpaths that begin with `$ORIGIN`. If a library is in the package, but no file finds it that way, the report has a line `not checked`. Often, a script tells where to look, as in an AppImage.
- Libraries such as `libX11.so.6`, which every Linux distribution offers but not every computer has, are listed after `not checked`.
- The dependencies of a `.deb` or `.rpm` file count, but Crossbin does not know which libraries those packages have. It lists the ones that are needed after `not checked`. Most `.rpm` files also name the libraries themselves, such as `libssl.so.3()(64bit)`. Then nobody can install the package without them, and there is nothing left to check.
- Windows files inside a macOS app are not judged, because nobody can start them there. The report says so with a line `not checked`.
- The same is true for the launchers `cli.exe` and `gui.exe` of setuptools, if they belong to a Python that the package brings along. setuptools copies them when it installs scripts, and nobody starts them where they are.
- Extensions find what their host brings along: Python has `vcruntime140.dll` and `vcruntime140_1.dll`, Java and PHP also have `msvcp140.dll`. Node and Ruby for Windows have none of them. Crossbin recognises extensions by the package (`.whl`, `.jar`, `.gem`, `.vsix`) or by the host's DLL that they use, so check packages as they are, not unpacked.
- The macOS versions of libraries are compared with those of other files, see [`mac-min-version`](../crates/crossbin-check/RULES.md#mac-min-version).

### What it reports first

Errors come before warnings. Among them, problems of programs come first, along with those of the libraries that a program needs to start. `needed by` names these programs, unless they have the same problem themselves and are already listed.

`which no program links` stands behind libraries that no program in the package needs to start. Many of them are plugins or extension modules, which a program loads only when it uses them, so a problem there can still matter. Others are left over. On macOS, this includes copies of a library under another name, such as `libfoo.dylib` beside `libfoo.1.dylib`, if everything asks for the second one. Their errors only count as warnings. If a package has no programs for that system, as most wheels, Crossbin does not say anything about it.

### Files from strangers

`crossbin check` never runs the files that it checks, and writes nothing but its report. It is meant to survive files that somebody damaged or built to do harm:

- It unpacks only into memory, and gives up if a package grows to more than a hundred times its size and 1 GB. It needs little more than the size of the largest program or library as memory, at most about 1 GB for files in packages. For a `.7z` file that was packed with a large dictionary, it needs memory for this dictionary, too, and it skips files with more than 512 MB. It also gives up if the names of all files, and what they name themselves, need more than 256 MB. LibreOffice, one of the largest packages, needs 34 MB.
- It gives up on files that name more than 2,000 libraries, for example, or whose names are much longer than the file because many entries share them, and says so. The same goes for a package whose files look for others millions of times.
- Names of files, libraries and functions can contain anything. The text shows control characters as `\u{1b}`, for example, and lines to copy have quotes where a shell needs them. The JSON output has the exact names.

There is no limit for the time. If strangers can upload files, use `timeout 60 crossbin check FILE`.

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

[RULES.md](../crates/crossbin-check/RULES.md) explains each rule and how to solve the problem. `crossbin explain RULE` prints the same.

| Rule | Severity | Meaning |
|---|---|---|
| [`win-vc-runtime`](../crates/crossbin-check/RULES.md#win-vc-runtime) | error | The Visual C++ runtime is missing |
| [`win-debug-runtime`](../crates/crossbin-check/RULES.md#win-debug-runtime) | error | The debug version of a runtime is needed |
| [`win-mingw-runtime`](../crates/crossbin-check/RULES.md#win-mingw-runtime) | error | A library of MinGW is missing |
| [`win-host-runtime`](../crates/crossbin-check/RULES.md#win-host-runtime) | info | Nothing wrong: a runtime that comes with Python, Java or PHP |
| [`win-unknown-dll`](../crates/crossbin-check/RULES.md#win-unknown-dll) | warning | A DLL is neither in the package nor known as part of Windows |
| [`win-missing-function`](../crates/crossbin-check/RULES.md#win-missing-function) | error | A DLL of the package lacks a function that is needed |
| [`win-wrong-architecture`](../crates/crossbin-check/RULES.md#win-wrong-architecture) | error | A DLL of the package is for another processor |
| [`win-misleading-name`](../crates/crossbin-check/RULES.md#win-misleading-name) | warning | The name promises another processor than the program is for |
| [`win-old-vc-runtime`](../crates/crossbin-check/RULES.md#win-old-vc-runtime) | warning | The Visual C++ runtime of the package is older than the compiler |
| [`win-missing-assembly`](../crates/crossbin-check/RULES.md#win-missing-assembly) | error | The manifest asks for a side-by-side assembly that is missing |
| [`win-old-common-controls`](../crates/crossbin-check/RULES.md#win-old-common-controls) | error | The manifest does not ask for the version of `comctl32.dll` that is needed |
| [`win-missing-qt-plugin`](../crates/crossbin-check/RULES.md#win-missing-qt-plugin) | error | The plugin that every Qt program needs is missing |
| [`win-api-too-new`](../crates/crossbin-check/RULES.md#win-api-too-new) | error | A function is newer than `--min-windows` |
| [`win-subsystem-version`](../crates/crossbin-check/RULES.md#win-subsystem-version) | error | The file asks for a newer Windows than `--min-windows` |
| [`win-cpu-too-new`](../crates/crossbin-check/RULES.md#win-cpu-too-new) | error, warning | A program in Go only runs on processors with AVX2, for example |
| [`mac-min-version`](../crates/crossbin-check/RULES.md#mac-min-version) | any | The file needs a newer macOS than it should |
| [`mac-api-too-new`](../crates/crossbin-check/RULES.md#mac-api-too-new) | error, warning | The oldest macOS lacks a part of the C++ library or a library of Swift that the file uses |
| [`mac-no-version`](../crates/crossbin-check/RULES.md#mac-no-version) | warning | The file does not say which macOS it needs |
| [`mac-foreign-dylib`](../crates/crossbin-check/RULES.md#mac-foreign-dylib) | error | A library is expected where only a package manager puts it |
| [`mac-missing-dylib`](../crates/crossbin-check/RULES.md#mac-missing-dylib) | error, warning | A library of the package is missing |
| [`mac-misleading-name`](../crates/crossbin-check/RULES.md#mac-misleading-name) | warning | The name promises another processor than the program is for |
| [`mac-not-executable`](../crates/crossbin-check/RULES.md#mac-not-executable) | error, warning | The package does not mark the program as executable |
| [`mac-missing-symbol`](../crates/crossbin-check/RULES.md#mac-missing-symbol) | error | A library of the package lacks something that is needed |
| [`mac-missing-qt-plugin`](../crates/crossbin-check/RULES.md#mac-missing-qt-plugin) | error | The plugin that every Qt program needs is missing |
| [`mac-duplicate-rpath`](../crates/crossbin-check/RULES.md#mac-duplicate-rpath) | error | The same rpath twice, which newer versions of macOS refuse |
| [`mac-broken-signature`](../crates/crossbin-check/RULES.md#mac-broken-signature) | error | The file was changed after it was signed |
| [`mac-library-validation`](../crates/crossbin-check/RULES.md#mac-library-validation) | error | The program has the hardened runtime, but another team signed a library that it needs |
| [`mac-unsealed-app`](../crates/crossbin-check/RULES.md#mac-unsealed-app) | warning | The main program of an app is signed, but not the app as a whole, so macOS calls it damaged |
| [`mac-unsigned`](../crates/crossbin-check/RULES.md#mac-unsigned) | error | arm64 code without a signature |
| [`linux-glibc-too-new`](../crates/crossbin-check/RULES.md#linux-glibc-too-new) | error, warning | The file needs a newer glibc than the oldest that has to work |
| [`linux-libstdcxx-too-new`](../crates/crossbin-check/RULES.md#linux-libstdcxx-too-new) | error | The file needs a newer C++ library than old systems have |
| [`linux-missing-library`](../crates/crossbin-check/RULES.md#linux-missing-library) | warning | A library is neither in the package nor the same on every distribution |
| [`linux-foreign-library`](../crates/crossbin-check/RULES.md#linux-foreign-library) | error | A library is needed by a path that only exists on the computer that built the file |
| [`linux-wrong-library`](../crates/crossbin-check/RULES.md#linux-wrong-library) | error | A library of the package lacks a version that is needed |
| [`linux-foreign-interpreter`](../crates/crossbin-check/RULES.md#linux-foreign-interpreter) | error, warning | The program is started through a file that other computers do not have |
| [`linux-needs-musl`](../crates/crossbin-check/RULES.md#linux-needs-musl) | warning | The file only runs on Alpine Linux and similar systems |
| [`linux-needs-fuse2`](../crates/crossbin-check/RULES.md#linux-needs-fuse2) | warning | The AppImage needs a library that new distributions do not install |
| [`linux-misleading-name`](../crates/crossbin-check/RULES.md#linux-misleading-name) | warning | The name promises another processor than the program is for |
| [`linux-not-executable`](../crates/crossbin-check/RULES.md#linux-not-executable) | error, warning | The package does not mark the program as executable |
| [`linux-executable-stack`](../crates/crossbin-check/RULES.md#linux-executable-stack) | error, warning | New versions of glibc refuse to load the library |
| [`linux-cpu-too-new`](../crates/crossbin-check/RULES.md#linux-cpu-too-new) | error, warning | The file does not start on processors without AVX2, for example |
| [`linux-page-size`](../crates/crossbin-check/RULES.md#linux-page-size) | error | An arm64 file does not work with large memory pages, or a file is damaged |
| [`linux-missing-qt-plugin`](../crates/crossbin-check/RULES.md#linux-missing-qt-plugin) | error | The plugin that every Qt program needs is missing |

## JSON output

`--format json` prints an object. Its `files` have one entry for each binary, and one for each file that Crossbin could not check:

```json
{
  "version": 1,
  "assumed": ["has to work on Windows 10.0.17763 and later (--min-windows)"],
  "missing": [],
  "accepted": [],
  "files": [
    {
      "path": "dist/mytool-1.0-windows-x64.zip/mytool-1.0/mytool.exe",
      "format": "pe",
      "arches": ["x86_64"],
      "toolchain": "rust",
      "role": "program",
      "needs": [
        {
          "windows": "8.0",
          "libraries": ["api-ms-win-core-synch-l1-2-0.dll", "api-ms-win-crt-heap-l1-1-0.dll", "api-ms-win-crt-locale-l1-1-0.dll", "api-ms-win-crt-math-l1-1-0.dll", "api-ms-win-crt-runtime-l1-1-0.dll", "api-ms-win-crt-stdio-l1-1-0.dll", "api-ms-win-crt-string-l1-1-0.dll", "bcryptprimitives.dll", "kernel32.dll", "ntdll.dll", "vcruntime140.dll"]
        }
      ],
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
}
```

| Field | Content |
|---|---|
| `version` | The version of this format. It rises if a change can break scripts. New fields can appear without that |
| `assumed` | What the check took for granted, because no option says it, with the source in brackets. Empty if options name the oldest systems |
| `missing` | [Systems](#complete-releases) that the files have to be for, but are not |
| `accepted` | Problems that an [exception](#exceptions) of the project accepts, each with the `path`, `severity`, `rule`, `arch` and `message` as below, and the `reason`. They are not in `findings` |
| `files[].path` | The file. For packages, the path of the package and the one inside it. With `/`, on Windows as well |
| `files[].format` | `pe` for Windows, `macho` for macOS, `elf` for Linux. Without it, the file was not checked at all, and `not_checked` has the reason |
| `files[].arches` | Architectures, such as `x86_64`, `i386`, `arm64`. Universal binaries have several |
| `files[].toolchain` | What the file was made with, if Crossbin recognises it: `rust`, `go`, `mingw` or `visual-c++` |
| `files[].role` | `program`; `linked` for a library without which a program in the package does not start; `unlinked` for a library that no program in the package links, such as a plugin; `library` if the package has no programs for this system, or if PyInstaller has made them, because Python loads the libraries then |
| `files[].programs` | The programs that link the library, directly or through others. Only for `linked` |
| `files[].more` | `true` if there are more programs than those. Crossbin names up to 100 |
| `files[].through` | A library that links this one, if no program does so directly |
| `files[].needs` | What the file needs from the computer, even if that is no problem. Universal binaries have one entry for each architecture that something in the package uses. Empty if the file was not checked, and `not_checked` has the reason |
| `files[].needs[].arch` | The architecture concerned, only for universal binaries |
| `files[].needs[].windows` | The oldest Windows, going by the header of the file and the documentation of the functions that it needs to start. Functions without a documented version can need a newer one, and `not_checked` has their number |
| `files[].needs[].macos` | The oldest macOS, going by the header of the file and what it uses of the C++ library |
| `files[].needs[].glibc` | The oldest glibc. Missing if the file does not ask for a version, for example because it is linked statically or made for musl |
| `files[].needs[].gcc` | The oldest version of GCC whose `libstdc++` and `libgcc` are new enough. Missing if the file does not ask for a version, or if they are in the package |
| `files[].needs[].libraries` | The libraries that are not in the package, by the names that the file has for them. This includes those of the system, and those without which the file still starts |
| `files[].findings` | Problems, errors first |
| `files[].findings[].rule` | One of the [rules](#rules). Use this in scripts, not the message |
| `files[].findings[].severity` | `error`, `warning` or `info` |
| `files[].findings[].arch` | The architecture concerned, only for universal binaries |
| `files[].findings[].message` | One sentence for people |
| `files[].findings[].functions` | The functions that need this version of glibc, if they are only a few. Others may need one that is older, but still too new |
| `files[].findings[].help` | What to do about it, if there is a hint |
| `files[].findings[].fix` | A line to copy, if one solves the problem in most projects: `line` is the text, `how` says where it belongs, and `toolchain` is there if the line only fits one compiler |
| `files[].not_checked` | Questions that the check could not answer |

So an empty list of `findings` alone is not a good result. If a file is damaged or cannot be read, the exit code is 2. If it only has to be unpacked first, the exit code does not change.

## Reports for GitHub and GitLab

`--format github` prints the text, followed by notes for GitHub Actions. They appear on the page of the workflow run, and in the "Checks" tab of a pull request. Each problem gets one note, however many files have it, because GitHub shows only ten errors and ten warnings of each step. If the environment variable `GITHUB_STEP_SUMMARY` is set, as in every job, Crossbin also adds a summary to the page of the run.

`--format gitlab` makes a [code quality report](https://docs.gitlab.com/ci/testing/code_quality/), which GitLab shows in merge requests. Errors have the severity `critical` there, and warnings `minor`. GitLab only shows what differs from the target branch, so the report has to exist there, too. New versions in the names of packages and libraries do not turn a known problem into a new one.

Both leave out findings of the severity `info`.

## Reports in SARIF

`--format sarif` makes a report in [SARIF 2.1.0](https://docs.oasis-open.org/sarif/sarif/v2.1.0/sarif-v2.1.0.html), a standard for programs that collect and compare the results of checks. GitHub [shows such reports](guide.md#keep-a-list-of-problems-on-github) under "Security". For GitLab, `--format gitlab` is better: it reads SARIF only in the tier Ultimate, and then [keeps only one problem](https://docs.gitlab.com/user/application_security/detect/sarif/#deduplication-and-finding-identity) of each rule and file.

| Field | Content |
|---|---|
| `results` | One entry for each problem of each file, with the severity `error` or `warning` as `level`. Those of the severity `info` are left out |
| `results[].ruleId` | One of the [rules](#rules), or `contains` for a [system](#complete-releases) that is missing |
| `results[].message` | The name of the file and what is wrong, then what to do about it |
| `results[].locations` | One file, with the same path as in the JSON output. For packages, this is the path of the package and the one inside it. There is no line, because binaries have none |
| `results[].partialFingerprints` | `primaryLocationLineHash` stays the same in the next build, also if the names of packages and libraries contain another version |
| `results[].suppressions` | Empty, or for a problem that an [exception](#exceptions) of the project accepts, the reason as `justification`. GitLab leaves such problems out, but GitHub shows them like all others |
| `results[].properties.fix` | A line to copy, if there is one, as in the JSON output |
| `invocations[].executionSuccessful` | `false` if something could not be checked, as with the exit code 2 |
| `invocations[].toolExecutionNotifications` | What was not checked: `error` for files that are damaged or cannot be read, `warning` for those to unpack first, and `note` for questions that the check could not answer |
| `invocations[].toolConfigurationNotifications` | What the check assumed |
| `tool.driver.rules` | The explanations of the rules that occur |

## GitHub action

`uses: eseifert/crossbin@v0.8.0` downloads this version of Crossbin, compares the checksum, checks the signature, and runs `crossbin check --format github`. It works on runners with Linux, Windows and macOS. Later steps can call `crossbin`, but only on Linux can they run programs with it.

The signature says that the release workflow of Crossbin built the download for this version. So the action notices if somebody replaces the files of a release. This needs [`gh`](https://cli.github.com) 2.70 or newer, but no token. The runners of GitHub have it. On others, and in containers, install it first, or the action fails.

| Input | Meaning | Default |
|---|---|---|
| `path` | Files, packages or directories to check, one per line | only install Crossbin |
| `min-windows` | As `--min-windows` | as in `crossbin check` |
| `min-macos` | As `--min-macos` | as in `crossbin check` |
| `min-glibc` | As `--min-glibc` | as in `crossbin check` |
| `ignore` | Rules to leave out, separated by spaces | none |
| `strict` | `true` to fail for warnings, too | `false` |

Put quotes around versions such as `"11.0"`. Otherwise, YAML takes them for numbers.

## `crossbin compare`

```
crossbin compare [OPTIONS] <OLD> <NEW>
```

Finds out what got worse since the last release. Nothing is executed.

| Argument or option | Meaning | Default |
|---|---|---|
| `<OLD>`, `<NEW>` | The last release and the new one. Each is a file, a package or a directory, and [everything that `crossbin check` reads](#what-it-reads) counts | |
| `--min-windows <VERSION>` | Files may need up to this [Windows version](#windows-versions), whatever the last release needed | `10.0.17763`, as in `crossbin check` |
| `--min-macos <VERSION>` | Files may need up to this version of macOS | none may need a newer one than before |
| `--min-glibc <VERSION>` | Files may need up to this version of the GNU C library | `2.28`, as in `crossbin check` |
| `--config <FILE>` | Read the [settings of the project](#crossbintoml) from this file | `crossbin.toml` in the current directory, if there is one |
| `--strict` | Exit with 1 for warnings, too | |
| `--format <FORMAT>` | `text` for people and AI agents, or `json` for scripts | `text` |

| Exit code | Meaning |
|---|---|
| 0 | No new errors |
| 1 | At least one new error, or with `--strict` a new warning or a package that is gone |
| 2 | A file could not be read, one of the releases contains no binaries, or the command line is wrong |

It reports a file that needs a newer Windows, macOS, glibc or C++ library than the same package did before. So it finds what `crossbin check` cannot know: a program that needs macOS 14 has no mistake, but the last version may have worked with macOS 12.

It also reports the errors and warnings of `crossbin check` that the same package did not have before. Those that both releases have are left out, even if the file has another name now, or a missing library another version. So `crossbin compare` can be used in projects with known problems, and only fails for new ones. If a package already needed a DLL of the Visual C++ runtime, others of this runtime are no new problem. Warnings of `mac-min-version` are left out if they only guess whether a version is intended. Those about the name of a wheel or about `Info.plist` count.

If a package has no program for a system or a processor any more, that is an error. It is only a warning if some users may not notice it: if the package still has files for other systems, if only some of its programs were for this processor, if another new package has such a program, or if computers with this processor can run the one that is left, such as Macs with Apple silicon those for Intel. In packages without programs, the libraries count.

The newest version that anything in a package needs is what counts. If that stays the same, Crossbin also compares each program, along with the libraries of the package that it links. Otherwise a plugin that always needed macOS 15 would hide that the program itself now needs macOS 14 instead of 12. If a library is the reason, the message names it.

If a newer system is intended, name it, for example with `--min-macos 14.0`. Crossbin then still mentions the change with the word `info`, but it is no error. For the C++ library, the version counts that comes with `--min-glibc`. If the C library already needs a system that has it, Crossbin only names the C library.

### How it recognises packages

Crossbin compares packages, not single files, because files get split and merged from one release to the next. Packages inside of others belong to the outermost one. Of loose files, each program in the directory of the release counts as a package of its own, and so does each subdirectory. All other files there count as one.

- Names that only differ in versions with a dot, such as `mytool-1.0-linux.zip` and `mytool-1.1-linux.zip`, belong together.
- Of the others, those belong together that have the most words of their names in common, at least half of them, and contain files for the same systems. `x86_64`, `amd64`, `x64` and `win64` count as the same word, and so do other names of the same system or processor. If two packages fit equally well, Crossbin takes neither.
- If both releases consist of one package, their names do not matter.

What has no counterpart is listed as `new` or `gone`. If a package appears in both lists under different names, Crossbin did not recognise it. Then compare the two files directly. For new packages, use `crossbin check`.

### JSON output of `crossbin compare`

`--format json` prints an object:

```json
{
  "version": 1,
  "assumed": [
    "may need up to Windows 10.0.17763 (--min-windows)",
    "may need up to glibc 2.28 (--min-glibc)"
  ],
  "changes": [
    {
      "path": "dist/mytool-1.1-linux-x64.tar.gz/mytool-1.1/mytool",
      "severity": "error",
      "rule": "linux-glibc-too-new",
      "arch": "x86_64",
      "message": "needs glibc 2.34, up from 2.18",
      "old": "2.18",
      "new": "2.34"
    },
    {
      "path": "dist/mytool-1.1-macos-arm64.tar.xz/mytool-1.1/mytool",
      "severity": "error",
      "rule": "mac-min-version",
      "arch": "arm64",
      "message": "needs macOS 14.0, up from 12.0",
      "old": "12.0",
      "new": "14.0"
    },
    {
      "path": "dist/mytool-1.1-macos-arm64.tar.xz/mytool-1.1/mytool",
      "severity": "error",
      "rule": "mac-foreign-dylib",
      "arch": "arm64",
      "message": "needs /opt/homebrew/opt/xz/lib/liblzma.5.dylib: this path exists only where the library was installed separately, for example by Homebrew"
    }
  ],
  "accepted": [],
  "packages": [
    {
      "old": "last-release/mytool-1.0-linux-x64.tar.gz",
      "new": "dist/mytool-1.1-linux-x64.tar.gz"
    },
    {
      "old": "last-release/mytool-1.0-macos-arm64.tar.xz",
      "new": "dist/mytool-1.1-macos-arm64.tar.xz"
    },
    {
      "old": "last-release/mytool-1.0-windows-x64.zip",
      "new": "dist/mytool-1.1-windows-x64.zip"
    }
  ],
  "not_checked": []
}
```

| Field | Content |
|---|---|
| `version` | The version of this format. It rises if a change can break scripts. New fields can appear without that |
| `assumed` | Which versions files may need, because no option says it |
| `changes` | What got worse, errors first |
| `accepted` | What got worse, but is accepted by an [exception](#exceptions), each with a `reason` |
| `changes[].path` | The file in the new release that has the problem or needs the version, or the package that has nothing for a system any more. If several do, it is the first one. If only a program got worse, it is the program, even if one of its libraries is the reason |
| `changes[].severity` | `error`, `warning`, or `info` for a newer version that the options or their defaults allow |
| `changes[].rule` | The [rule](#rules) that tells what to do about it. It is missing if the package has nothing for a system any more |
| `changes[].arch` | The architecture concerned |
| `changes[].message` | One sentence for people |
| `changes[].old`, `changes[].new` | The versions that were and are needed, if the change is about a version. `old` is also missing if there was none, for example because the program was linked statically |
| `packages` | Which packages were compared. `old` is `null` for new ones, and `new` for those that are gone |
| `not_checked` | Files that could not be checked, each with a `path` and a `reason` |

## `crossbin explain`

```
crossbin explain [RULE]
```

Prints what a rule finds and how to solve the problem, without a network. Without a rule, it lists all of them with a short description.

| Argument or option | Meaning |
|---|---|
| `[RULE]` | The name that `crossbin check` prints in brackets, such as `win-vc-runtime` |

Exit code: 0, or 2 if there is no such rule.

## `crossbin run`

```
crossbin run [OPTIONS] <PROGRAM> [ARGS]...
```

Runs a Windows program through Wine or a macOS program through Darling. Only Crossbin for Linux has this command. Linux programs are started directly, so scripts need not tell them apart.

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

## `crossbin.toml`

A project can keep its settings in this file, so that everybody checks in the same way, on their own computers and in the CI:

```toml
# The oldest systems that have to work.
min-windows = "10.0.19045"
min-macos = "11.0"
min-glibc = "2.31"

# A release without one of these is not complete.
contains = ["windows-x86_64", "macos-arm64", "linux-x86_64"]

# Problems that are known and accepted.
[[accept]]
rule = "win-vc-runtime"
files = ["mytool-*-windows-x64.zip"]
reason = "The setup program installs the runtime"
```

`crossbin check` and `crossbin compare` read it from the current directory, or from where `--config` says. Everything in it is optional, and options of the command line win. The report names the file behind each version that comes from there.

A file `crossbin.toml` inside the directories or packages that are checked does not count, because it could hide their problems. For the same reason, do not run Crossbin inside a directory that you got from strangers. Unknown names are errors, with the number of the line. `--config /dev/null`, or `--config NUL` on Windows, ignores all settings.

| Name | Meaning |
|---|---|
| `min-windows`, `min-macos`, `min-glibc` | As the options with these names. Put the versions in quotes |
| `contains` | The [systems](#complete-releases) for which a release has to contain something, as with `--contains`. Only for `crossbin check` |
| `[[accept]]` | An exception. There can be any number of them |
| `accept.rule` | The [rule](#rules) that it is about |
| `accept.files` | Only accept the problem in these files. See below. Without it, all files count |
| `accept.library` | Only accept the problem if the message names this library. `*` stands for any text |
| `accept.reason` | Why this is no problem. It is required, and the report shows it |

### Complete releases

If the job for one system fails or its files get lost, everything that is left can be without problems. With `contains` or `--contains`, `crossbin check` fails if there is nothing for a system. All paths of the command line count together.

A system is `windows`, `macos` or `linux` with a processor, such as `linux-arm64`. The processors have the same names as in the report. Programs count, and libraries only in packages without programs for that system, such as wheels. So an ARM library that was left in a package for Intel does not count.

Files that Crossbin cannot open, such as `.pkg`, do not count either. The message then says that some files were not checked. If a job only sees the files for one system, give it another file with `--config`, or name the system with `--contains`, which replaces the setting.

### Exceptions

An accepted problem does not change the exit code. The report still lists it, with the word `accepted` and the reason, and so does the field `accepted` of the JSON output. The report [in SARIF](#reports-in-sarif) marks it. With `--omit-accepted`, no report lists it. Unlike `--ignore`, an exception can be limited to the files and the library that you know about, so that Crossbin still reports the same problem elsewhere.

- `files` contains names of files, directories or packages, at any depth. A directory or a package counts with everything in it. `*` stands for any text in a name, and `**` for any number of directories, as in `mytool-*.zip/**/helper.exe`. Upper and lower case matter.
- An exception for a rule about versions, such as `linux-glibc-too-new`, accepts any version, also one that is even newer later. If possible, change the oldest version instead.
- `crossbin check` names exceptions that nothing needs, but does not fail for them, because one job of a CI often sees only a part of the files.
- For `crossbin compare`, the exceptions count for what is new.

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

## Container image

`ghcr.io/eseifert/crossbin:0.8.0` is an image for x86-64 to build and test Windows programs, a download of about 600 MB. It is made from [`ci/Containerfile`](../ci/Containerfile) and contains:

- Ubuntu 26.04 with `git`, `curl`, `make` and `xz`
- Crossbin in `/usr/local/bin`
- Wine for programs with 64 and 32 bits, set up in advance in `/opt/crossbin`, so that the first program starts within seconds
- MinGW for C and C++, for 64 bits: `x86_64-w64-mingw32-gcc` and `x86_64-w64-mingw32-g++`
- `CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER` and `go_windows_amd64_exec`, so that Cargo and Go run Windows programs with Crossbin and end them after 10 minutes

Darling is not included, and neither are Windows versions of `sh` and `echo`, see [Provide programs that tests call](guide.md#provide-programs-that-tests-call).

The container has to run as root, as it does in GitHub Actions and GitLab CI, because Wine only works with files of the same user. For another user, set `CROSSBIN_HOME` to a directory that belongs to them. Crossbin then sets up Wine once more.

All programs except Crossbin are unchanged packages of Ubuntu. Their licences are in `/usr/share/doc`, and [Ubuntu](https://packages.ubuntu.com) has their source code.

## Supported systems

`check`, `compare` and `explain` work on Linux, Windows and macOS, with the same results. `run`, `doctor` and `stop` are only for Linux.

| Binary | `check` | `run` on x86-64 Linux |
|---|---|---|
| Windows x86-64 | yes | with Wine; tested with 11.22 and with 10.0 of Debian and Ubuntu |
| Windows i386 | yes | with Wine, not tested by us |
| Windows arm64 | yes | no |
| macOS x86-64 | yes | with Darling, tested with nightly builds of December 2026 |
| macOS arm64 | yes | no |
| Linux, all common processors | yes | started directly, if this computer can |

The same goes for the library [`crossbin-check`](https://docs.rs/crossbin-check): it works on all three systems.
