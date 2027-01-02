# Guide

How to do common tasks with Crossbin. Every option is explained in the [reference](reference.md).

- [Check a release before you publish it](#check-a-release-before-you-publish-it)
- [Compare with the last release](#compare-with-the-last-release)
- [Let GitHub or GitLab check every build](#let-github-or-gitlab-check-every-build)
- [Before you run programs](#before-you-run-programs)
- [Run your tests as Windows programs](#run-your-tests-as-windows-programs)
- [Test a Python wheel for Windows](#test-a-python-wheel-for-windows)
- [Try a program on a newly installed Windows](#try-a-program-on-a-newly-installed-windows)
- [Run macOS programs](#run-macos-programs)
- [Use Crossbin with an AI coding agent](#use-crossbin-with-an-ai-coding-agent)
- [Use the results in scripts](#use-the-results-in-scripts)
- [Find mistakes that Wine does not show](#find-mistakes-that-wine-does-not-show)
- [When something goes wrong](#when-something-goes-wrong)
- [Clean up](#clean-up)

## Check a release before you publish it

Put everything that you want to publish into one directory, and check it as a whole:

```sh
crossbin check dist
```

Crossbin looks at all binaries for Windows, macOS and Linux in there, also inside packages, and skips everything else.

Say which systems you want to support:

```sh
crossbin check --min-windows 10.0.19045 --min-macos 11.0 --min-glibc 2.31 dist
```

Without these options, Crossbin assumes Windows 10 1809 and, for Linux, glibc 2.28, which RHEL 8 has. For macOS it warns if a library needs a newer version than the other files, which usually means that a setting was forgotten. The [reference](reference.md#windows-versions) lists the numbers of Windows versions, and [`linux-glibc-too-new`](../crates/crossbin-check/RULES.md#linux-glibc-too-new) tells which distribution has which glibc.

Each problem comes with a hint. `crossbin explain RULE` tells more about it, with the settings for common compilers. The same text is [here](../crates/crossbin-check/RULES.md).

Crossbin opens `.msi` files and **installers** made with NSIS, as those of Tauri and electron-builder. Others have to be unpacked first. For Inno Setup, use [`innoextract`](https://constexpr.org/innoextract/):

```sh
innoextract --output-dir unpacked mytool-setup.exe
crossbin check unpacked
```

Crossbin opens most disk images for macOS itself, and says which ones it skips. 7-Zip also opens these. Add the option `-snld20`. Otherwise it leaves out some symbolic links, and Crossbin may report libraries as missing.

## Compare with the last release

A new compiler or a new image in the CI can raise what your files need, without any change in your project. Users of older systems notice it after the release. `crossbin compare` notices it before. It needs the files of the last release, which `gh` can download from GitHub:

```console
$ gh release download --pattern '*' --dir last-release
$ crossbin compare last-release dist
dist: 2 files got worse since last-release
  error: needs glibc 2.34, up from 2.18 (linux-glibc-too-new)
    in mytool-1.1-linux-x64.tar.gz/mytool-1.1/mytool
  error: needs macOS 14.0, up from 12.0 (mac-min-version)
    in mytool-1.1-macos-arm64.tar.xz/mytool-1.1/mytool
  error: needs /opt/homebrew/opt/xz/lib/liblzma.5.dylib: this path exists only where the library was installed separately, for example by Homebrew (mac-foreign-dylib)
    in mytool-1.1-macos-arm64.tar.xz/mytool-1.1/mytool
  assumed: may need up to Windows 10.0.17763 (--min-windows)
  assumed: may need up to glibc 2.28 (--min-glibc)
  not checked: 45 imported functions without a documented minimum Windows version
  not checked: whether the oldest macOS version has every system function it uses, apart from C++
```

Here, the CI built the files on newer systems than before. The last error is something that `crossbin check` finds as well, but the last release did not have it. Problems that both releases have are left out.

Without a tag, `gh` takes the latest release. File names may contain versions, and Crossbin shows which packages have no counterpart.

If you want to require newer systems, say so. Then these are no errors any more, and the lines begin with `info`:

```sh
crossbin compare --min-glibc 2.34 --min-macos 14.0 last-release dist
```

`crossbin check` answers another question: whether the files work on the systems that you name, whatever they needed before. Use both before a release.

## Let GitHub or GitLab check every build

`crossbin check` fails if there are errors, so it works in any CI system. Run it after the jobs that build your packages, so that it sees all of them. Let the job that publishes wait for it. You can also check each package in the job that builds it, on Windows and macOS as well.

Warnings do not make it fail. One of them matters here: `win-unknown-dll` may mean that you forgot to ship a DLL. With `--strict`, warnings count as well. If you have a good reason for something that Crossbin reports, accept it in a file `crossbin.toml` in the main directory of your project. Crossbin then still reports the same problem in other files, and new problems:

```toml
min-glibc = "2.31"

[[accept]]
rule = "win-vc-runtime"
files = ["mytool-*-windows-x64.zip"]
reason = "The setup program installs the runtime"
```

The file can also contain the oldest systems that you support, so that the CI and everybody else check in the same way. With `contains`, Crossbin also notices if the files for a system are missing altogether:

```toml
contains = ["windows-x86_64", "macos-arm64", "linux-x86_64"]
```

The [reference](reference.md#crossbintoml) describes it. To leave out a rule only once, use `--ignore`.

For GitHub Actions, add this job. `build` stands for the jobs that upload your files:

```yaml
  check-release:
    needs: build
    runs-on: ubuntu-latest
    steps:
      - uses: actions/download-artifact@v8
        with:
          path: dist
      - uses: eseifert/crossbin@v0.8.0
        with:
          path: dist
          min-macos: "11.0"
```

If your project has a [`crossbin.toml`](reference.md#crossbintoml), put `- uses: actions/checkout@v7` in front of the other steps, or the job does not see the file.

The problems then appear on the page of the workflow run, and in the "Checks" tab of a pull request. The [reference](reference.md#github-action) lists all inputs. Without `path`, the action only installs Crossbin, so that later steps can call it.

For GitLab, where `build` stands for the jobs that keep `dist` as an artifact:

```yaml
include:
  - remote: https://raw.githubusercontent.com/eseifert/crossbin/v0.8.0/ci/gitlab.yml

check-release:
  extends: .crossbin-check
  stage: test
  needs: [build]
  variables:
    CROSSBIN_PATHS: dist
    CROSSBIN_OPTIONS: --min-macos 11.0
```

The problems then appear in the merge request, as a code quality report. GitLab only shows what differs from the target branch, so let the job run there, too. If a path contains spaces, write your own `script`, and the job still installs Crossbin before it.

In any other system, download Crossbin as in the [README](../README.md#installing), and run `crossbin check`.

### Keep a list of problems on GitHub

GitHub can also keep a list under "Security", which shows since when a problem exists and when it was solved. This is free for public repositories. Others need GitHub Code Security. The job above needs this permission:

```yaml
    permissions:
      contents: read
      security-events: write
```

Add these steps to its end:

```yaml
      - if: ${{ !cancelled() }}
        run: |
          crossbin check --format sarif --output all.sarif --min-macos 11.0 dist || true
          jq 'del(.runs[].results[] | select(.suppressions != []))' all.sarif > crossbin.sarif
      - if: ${{ !cancelled() }}
        uses: github/codeql-action/upload-sarif@v4
        with:
          sarif_file: crossbin.sarif
          category: crossbin
```

`|| true` lets the upload take place although there are problems. The job still fails, because of the step with the action. The line with `jq` takes out the problems that your `crossbin.toml` accepts, because GitHub would show them as open. Let it run for your main branch, because the list shows what is there. In pull requests, GitHub only shows problems in lines that the request changes, so the notes of the action remain important there. If the name of a package contains its version, GitHub lists all of its problems again for each new version.

### In GoReleaser, dist, cibuildwheel and maturin

These tools build and publish in one go, so the check has to run in between. If it finds an error, nothing is published.

**[GoReleaser](https://goreleaser.com)** can call Crossbin for each program that it has built, in `.goreleaser.yaml`:

```yaml
builds:
  - hooks:
      post:
        - cmd: crossbin check "{{ .Path }}"
          output: true
```

In the workflow, put `- uses: eseifert/crossbin@v0.8.0` in front of GoReleaser, which installs Crossbin. `goreleaser release --snapshot --clean` tries it without publishing anything. The check does not see DLLs that you only add to the archives. If you do that, leave out the hook, and check the archives of such a snapshot before the release, for example with `crossbin check dist/*.zip`.

**[dist](https://axodotdev.github.io/cargo-dist/)**, also called cargo-dist, can run a workflow of yours before it publishes. Write this to `.github/workflows/crossbin.yml`:

```yaml
name: Crossbin

on:
  workflow_call:
    inputs:
      plan:
        required: true
        type: string

jobs:
  check:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/download-artifact@v8
        with:
          pattern: artifacts-build-local-*
          path: dist
          merge-multiple: true
      - uses: eseifert/crossbin@v0.8.0
        with:
          path: dist
          min-glibc: "2.35"
```

Add the workflow to the section `[dist]` of `dist-workspace.toml`, and run `dist generate`:

```toml
global-artifacts-jobs = ["./crossbin"]
```

Do not use `host-jobs`, because dist also makes the release if one of them fails. By default, dist builds for Linux on Ubuntu 22.04, which has glibc 2.35. For older systems, build with another [runner or container](https://axodotdev.github.io/cargo-dist/book/ci/customizing.html#custom-runners) and lower `min-glibc`.

**[cibuildwheel](https://cibuildwheel.pypa.io)** 4 or newer can check each wheel after repairing it, in `pyproject.toml`:

```toml
[tool.cibuildwheel]
inherit.audit-command = "append"
audit-command = "crossbin check {wheel}"
```

The first line keeps the check that cibuildwheel does by itself. In the workflow, put `- uses: eseifert/crossbin@v0.8.0` in front of cibuildwheel, on all systems. For Linux, Crossbin runs outside of the container, so it does not have to be installed there.

**[maturin](https://www.maturin.rs)** writes a workflow with `maturin generate-ci github`. Add this job to it, and `check-wheels` to the list `needs` of the job `release`:

```yaml
  check-wheels:
    needs: [linux, musllinux, windows, macos]
    runs-on: ubuntu-latest
    steps:
      - uses: actions/download-artifact@v8
        with:
          pattern: wheels-*
          path: dist
      - uses: eseifert/crossbin@v0.8.0
        with:
          path: dist
```

If you let maturin write the file again, add both again.

GoReleaser and cibuildwheel check one file at a time. So with them, do not write `contains` into `crossbin.toml`, or each check fails because the files for the other systems are missing.

### Run Windows tests without a Windows machine

A job on Linux can also run your tests with Wine. The container image `ghcr.io/eseifert/crossbin` has Wine, the MinGW compilers for C and C++, and Crossbin. Cargo and Go use Crossbin there without any settings. This is a job for GitLab and a Rust project:

```yaml
windows-tests:
  image: ghcr.io/eseifert/crossbin:0.8.0
  script:
    - curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --target x86_64-pc-windows-gnu
    - . ~/.cargo/env
    - cargo test --target x86_64-pc-windows-gnu
```

And the same for GitHub:

```yaml
  windows-tests:
    runs-on: ubuntu-latest
    container: ghcr.io/eseifert/crossbin:0.8.0
    steps:
      - uses: actions/checkout@v7
      - run: |
          curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --target x86_64-pc-windows-gnu
          . ~/.cargo/env
          cargo test --target x86_64-pc-windows-gnu
```

For other languages, install what you need with `apt-get`, for example `golang-go`, `cmake` or `meson`, and go on as in [Run your tests as Windows programs](#run-your-tests-as-windows-programs). The [reference](reference.md#container-image) tells what else is in the image.

These tests are quick and find most mistakes, but Wine is not Windows. Test on Windows, too, at least before a release. [How far to trust the results](accuracy.md) has numbers.

## Before you run programs

**Crossbin is not a sandbox.** Programs that you run can reach all your files, through drive `Z:` in Wine and `/Volumes/SystemRoot` in Darling. Only folders such as Documents and Desktop are empty ones of their own. Run code that you do not trust in a container without access to your files, or in a virtual machine.

Install Wine from your distribution, and let Crossbin look for problems:

```sh
crossbin doctor
```

This also tries whether Cargo and Go can build and run Windows programs, if they are installed. It does not look for C and C++ compilers. You need MinGW for these, which is the package `g++-mingw-w64-x86-64` on Debian and Ubuntu.

## Run your tests as Windows programs

### Cargo

```sh
rustup target add x86_64-pc-windows-gnu
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUNNER="crossbin run"
cargo test --target x86_64-pc-windows-gnu
```

`cargo run` works the same way. To keep the setting, put it into `~/.cargo/config.toml`:

```toml
[target.x86_64-pc-windows-gnu]
runner = ["crossbin", "run"]
```

Do not commit it with your project. Cargo would also use it on Windows, where Crossbin is not needed.

This tests a build with MinGW. If you publish one made with Visual C++, try that file, too: `crossbin run mytool.exe --version`.

### Go

Go looks for a program with a fixed name when it has to run a foreign binary. Save this as `go_windows_amd64_exec` in a directory of your `PATH`, and make it executable:

```sh
#!/bin/sh
exec env -u GOOS -u GOARCH -u CGO_ENABLED crossbin run --timeout 600 "$@"
```

Then this runs your tests on Linux:

```sh
GOOS=windows go test ./...
```

Without `env -u`, your tests would see the settings that are meant for the compiler. For macOS, name the file `go_darwin_amd64_exec`.

### CMake

Name Crossbin in the toolchain file, and CTest uses it:

```cmake
# windows.cmake
set(CMAKE_SYSTEM_NAME Windows)
set(CMAKE_C_COMPILER x86_64-w64-mingw32-gcc)
set(CMAKE_CXX_COMPILER x86_64-w64-mingw32-g++)
# Otherwise the tests need DLLs of MinGW, which Wine does not find.
set(CMAKE_EXE_LINKER_FLAGS_INIT -static)
set(CMAKE_CROSSCOMPILING_EMULATOR crossbin run)
```

```sh
cmake -B build --toolchain windows.cmake
cmake --build build
ctest --test-dir build
```

### Meson

Set `exe_wrapper` in the cross file:

```ini
# windows.ini
[binaries]
c = 'x86_64-w64-mingw32-gcc'
cpp = 'x86_64-w64-mingw32-g++'
ar = 'x86_64-w64-mingw32-ar'
strip = 'x86_64-w64-mingw32-strip'
exe_wrapper = ['crossbin', 'run']

[built-in options]
# Otherwise the tests need DLLs of MinGW, which Wine does not find.
c_link_args = ['-static']
cpp_link_args = ['-static']

[host_machine]
system = 'windows'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
```

```sh
meson setup build --cross-file windows.ini
meson test -C build
```

### Anything else

Put `crossbin run` in front of the program. Its output, input and exit code are passed on:

```sh
crossbin run --timeout 60 build/tests.exe --verbose
```

### Provide programs that tests call

Many tests for Windows expect `sh` or `echo`, because Git for Windows installs them on GitHub's machines. Wine has neither. Take Windows versions of them, for example from [busybox-w32](https://frippery.org/busybox/): copy `busybox64.exe` to `sh.exe` and `echo.exe` in one directory, and name that directory in `WINEPATH`:

```sh
export WINEPATH='Z:\home\me\windows-tools'
```

## Test a Python wheel for Windows

Python for Windows is available as a NuGet package, which only has to be unpacked. This installs your wheel and pytest next to it, and runs your tests:

```sh
curl -Lo python.zip https://www.nuget.org/api/v2/package/python/3.14.2
unzip -q python.zip -d python

python3 -m pip install --target site --platform win_amd64 --python-version 3.14 \
  --only-binary=:all: pytest dist/mytool-1.0-cp314-cp314-win_amd64.whl

PYTHONPATH=site crossbin run python/tools/python.exe -P -m pytest tests
```

`-P` keeps Python from importing `mytool` from the current directory instead of the wheel. pip does not notice dependencies that are only for Windows, so add them to its command line.

Wheels for macOS can only be checked, with `crossbin check`.

## Try a program on a newly installed Windows

Wine has its own versions of the Visual C++ runtimes, and so do GitHub's Windows machines. Programs start there that fail on a newly installed Windows. `--fresh` hides these runtimes and names what is missing:

```console
$ crossbin run mytool.exe --version
mytool 1.0
$ crossbin run --fresh mytool.exe --version
0134:err:module:import_dll Library VCRUNTIME140.dll (which is needed by L"Z:\\home\\me\\mytool.exe") not found
...
```

Runtimes that lie next to the program are still found, as on Windows. `crossbin check` reports the same mistake without running anything. `--fresh` also finds libraries that a program loads only later.

## Run macOS programs

Crossbin runs macOS programs for Intel (x86-64) through [Darling](https://www.darlinghq.org). If you do not want to install it, use the container from this repository. It needs [Podman](https://podman.io) but no special rights, and takes about 2 GB:

```sh
curl -LO https://raw.githubusercontent.com/eseifert/crossbin/main/tools/darling.Containerfile
podman build -t crossbin-darling -f darling.Containerfile .
```

Then run a program from the current directory, here one that Go has compiled on Linux:

```console
$ GOOS=darwin GOARCH=amd64 go build -o hello .
$ podman run --rm -v "$(command -v crossbin):/usr/local/bin/crossbin:ro" -v "$PWD:/work:ro" \
    crossbin-darling crossbin run /work/hello
crossbin: setting up Darling, only needed once ...
Hello from darwin
```

**If this takes longer than a minute, Darling itself is probably broken.** The container uses Darling's newest nightly build, and nobody tests those. On 26 December 2026, for example, the newest one never finished starting, while the two before it worked. List the builds that are available, and choose another:

```sh
curl -s "https://objectstorage.eu-frankfurt-1.oraclecloud.com/n/frkl6trjljgg/b/darlinghq/o?prefix=nightly/&fields=name" |
  grep -o 'darling-[0-9]*-[0-9a-f]*' | sort -u
podman build -t crossbin-darling --build-arg BUILD=darling-20261220-1b3b60d034 \
  -f darling.Containerfile .
```

Darling deletes builds after 7 days, so keep the image of one that works.

With `--rm`, every run sets Darling up again, which takes about 15 seconds. The container uses the `crossbin` of your computer, so your Linux must not be much newer than Ubuntu 26.04, on which the container is based. If SELinux blocks access to the files, as on Fedora, add `--security-opt label=disable`.

Programs for Apple silicon (arm64) cannot run, but `crossbin check` checks them.

## Use Crossbin with an AI coding agent

Agents like to call a build finished when it compiles. Crossbin tells them whether the files start on other computers, and what to change. Install the [skill](../skills/check-release-binaries/SKILL.md), which works with all agents that know the [Agent Skills](https://agentskills.io) format, such as Claude Code, Codex, Cursor and Gemini CLI. This command from [skills](https://github.com/vercel-labs/skills) copies it into your project for the agents that you choose:

```sh
npx skills add eseifert/crossbin
```

You can also copy the directory yourself, to `.claude/skills` for Claude Code, or to `.agents/skills` for most others.

An agent uses the skill when the task fits its description. To have every release build checked, say so in the project's `AGENTS.md` or `CLAUDE.md`:

```markdown
After changing the build or its dependencies, build the release files and run `crossbin check --min-windows 10.0.17763 --min-macos 11.0 --min-glibc 2.28 dist`. Solve what it reports, and do not use `--ignore` without asking. `crossbin explain RULE` tells more.
```

What makes this work without the skill, too:

- The text output is short. It lists each problem once, however many files have it, with a line to copy if there is one.
- `crossbin explain` has the documentation of all rules and needs no network.
- The exit codes tell whether there are errors, and whether something could not be checked.
- `crossbin check` never runs or changes the files, so you can allow it in general. Be careful with `crossbin run`: it [is not a sandbox](#before-you-run-programs).

## Use the results in scripts

The exit code of `crossbin check` is 0 without errors, 1 with errors, and 2 if something could not be checked. Programs that collect the results of several checks often read [SARIF](reference.md#reports-in-sarif). For your own scripts, ask for [JSON](reference.md#json-output). This lists all errors with [jq](https://jqlang.org):

```console
$ crossbin check --format json dist |
    jq -r '.files[] | .path as $path | .findings[] | select(.severity == "error") | "\($path): \(.rule)"'
dist/mytool-1.0-linux-x64.tar.gz/mytool-1.0/mytool: linux-glibc-too-new
dist/mytool-1.0-windows-x64.zip/mytool-1.0/mytool.exe: win-vc-runtime
dist/mytool-1.0-x64-mingw-ucrt.gem/lib/mytool/mytool.dll: win-vc-runtime
```

The JSON output also says what each file needs, even if that is no problem. This lists the oldest glibc, macOS or Windows:

```console
$ crossbin check --format json dist |
    jq -r '.files[] | .path as $path | .needs[] | "\($path): \(.glibc // .macos // .windows)"'
dist/mytool-1.0-linux-x64.tar.gz/mytool-1.0/mytool: 2.34
dist/mytool-1.0-py3-none-macosx_11_0_arm64.whl/mytool/libmytool.dylib: 11.0
dist/mytool-1.0-py3-none-win_amd64.whl/mytool/mytool.dll: 8.0
dist/mytool-1.0-windows-x64.zip/mytool-1.0/mytool.exe: 8.0
dist/mytool-1.0-x64-mingw-ucrt.gem/lib/mytool/mytool.dll: 8.0
dist/php_mytool-1.0-macos-arm64.tgz/mytool.so: 26.0
```

## Find mistakes that Wine does not show

### Line endings

Git for Windows usually changes line endings to CRLF when it checks out files. Tests that compare files can fail because of that. To try it, test a second copy:

```sh
git clone -c core.autocrlf=true . ../project-crlf
```

### Other differences

[How far to trust the results](accuracy.md) lists what Wine does differently, measured with the tests of ten projects.

## When something goes wrong

**The program ends with exit code 53 and prints nothing.** Wine did not find a DLL. `crossbin check` tells which one. For a library that is loaded later, run the program with `WINEDEBUG=-all,err+module`.

**`crossbin check` reports a DLL that is there.** Windows looks for DLLs next to the program. Check the whole directory instead of a single file, so that Crossbin knows where the program is.

**A program hangs.** Use `--timeout`. If Wine itself no longer answers, end it with `crossbin stop`.

**A program opens windows on your desktop.** Give it a display of its own, for example with `xvfb-run` from the package `xvfb`. Stop Wine first, as it stays with the display that it was started on:

```sh
crossbin stop
env -u WAYLAND_DISPLAY xvfb-run -a crossbin run mytool.exe
```

**Tests pass with Wine but fail on Windows, or the other way round.** See [How far to trust the results](accuracy.md). If the reason is not listed there, please [report](https://github.com/eseifert/crossbin/issues) it.

**The environment is broken.** Delete it, see below. The next run creates a new one.

## Clean up

Crossbin keeps the files of Wine and Darling in `~/.cache/crossbin`, about 400 MB for each version of Wine. To remove everything:

```sh
crossbin stop
rm -r ~/.cache/crossbin
cargo uninstall crossbin
```
