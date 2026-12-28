# How far to trust the results

## `crossbin check`

The check reads what a file says about itself: which libraries and functions it needs, which system version it asks for, and whether it is signed. An **error** means that the program will not start on at least one of the systems you asked for. A **warning** means that it may not, but the file alone cannot settle it. Read the warnings, too: a DLL that you forgot to ship is one, because Crossbin cannot know whether something else installs it.

It does not see:

- DLLs and functions that a program looks up only while it runs, with `LoadLibrary`, `GetProcAddress` or `dlopen`
- when a function appeared in Windows, if Microsoft's data does not say so. The report counts these functions as "not checked", including those of DLLs that are not part of Windows
- functions that a file imports by number instead of by name. They are not counted
- when a function appeared in macOS, because there is no free data about it. The C++ library is an exception, as LLVM documents its changes
- the libraries of Linux that a program loads by itself, and whether those that every distribution offers, such as `libX11.so.6`, are installed. The report lists them as "not checked"
- whether a script tells a Linux program where its libraries are. The report says so if it matters
- who has signed a macOS file. Crossbin only notices if there is no signature, or if the file was changed afterwards
- whether Windows and macOS trust the program after a download. For macOS, Apple has to notarise it
- mistakes in the program itself

For Linux, we compared the results with the tools that come with it. In 2338 files, among them those of Blender, FreeCAD, Neovim, OpenCV, PowerShell and VSCodium, Crossbin found the same newest version of glibc as `objdump`.

### Would it have found problems that users reported?

In December 2026 we checked releases that did not start for their users, and the later ones that solved it:

| Report | What was missing | In the broken release | In the solved one |
|---|---|---|---|
| [uutils/coreutils](https://github.com/uutils/coreutils/issues/10929) | Visual C++ runtime | found | no errors |
| [pnpm](https://github.com/pnpm/pnpm/issues/18983), its program `pnpr` | Visual C++ runtime | found | no errors |
| [Typst](https://github.com/typst/typst/issues/4242) | a library of Homebrew | found | no errors |
| [MeshPy](https://github.com/inducer/meshpy/issues/150) | libraries of MinGW | found | no errors |
| [pico-quick-toolchain](https://github.com/earlephilhower/pico-quick-toolchain/issues/30) | libraries of MinGW | found | no errors |
| [GHCup](https://github.com/haskell/ghcup-hs/issues/745) | library of MinGW | found | no errors |
| [Erigon](https://github.com/erigontech/erigon/issues/9063) | libraries of MinGW | found | we know of none |

These are few, none is about Linux, and we chose them because `crossbin check` is made for such problems. So they do not tell how many others it misses. Do you know a release that did not start, and Crossbin finds nothing? Please [report it](https://github.com/eseifert/crossbin/issues).

`tools/known-failures.sh` repeats this, so that no change to Crossbin loses one of these problems.

## `crossbin run`

Wine and Darling are not Windows and macOS. A failure is worth looking at. A pass is a good sign, but no proof. Keep a run on the real systems before each release.

### Windows tests of ten projects

In December 2026 we ran the Windows tests of ten projects with Wine 11.22, at commits that had passed on real Windows:

| Project | Passed | Failed | Reasons |
|---|---|---|---|
| ripgrep | 1360 | 0 | |
| fd | 273 | 0 | |
| hyperfine | 126 | 0 | needs `echo`, see the [guide](guide.md#provide-programs-that-tests-call) |
| flock | 16 | 0 | |
| Task | 831 | 1 | symbolic links |
| Ninja | 447 | 3 | invalid and very long file names |
| tempfile | 108 | 2 | deleted files that are still open |
| just | 2530 | 65 | mostly no `cygpath`, PowerShell or real `bash` |
| gopsutil | 98 | 22 | details about processors, processes and memory |
| fsnotify | 88 | 20 | watching subdirectories, symbolic links |

That is 98 % of about 6,000 tests.

### Do they find real bugs?

We also put ten Windows bugs, which had been fixed, back into six of these projects. The tests found eight of them every time, one only sometimes and one never.

### Do not rely on Wine for

- watching directories for changes
- symbolic links
- mistakes in the manifest of a program, which `crossbin check` finds instead
- information about the computer, such as processors and memory
- the order of files that were made in quick succession
- file names that Windows does not allow

### macOS

There are no such numbers for Darling yet, so treat running macOS programs as an experiment. Darling is less complete than Wine, and its nightly builds are untested: of three builds of December 2026, one did not start at all. The other two ran our small programs for the command line.
