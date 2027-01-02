# How far to trust the results

## `crossbin check`

The check reads what a file says about itself: which libraries and functions it needs, which system version it asks for, and whether it is signed. An **error** means that the program will not start on at least one of the systems you asked for. A **warning** means that it may not, but the file alone cannot settle it. Read the warnings, too: a DLL that you forgot to ship is one, because Crossbin cannot know whether something else installs it. If you ask for a version with `--min-macos`, files that need a newer one are errors, although macOS may still load them.

It does not see:

- DLLs and functions that a program looks up only while it runs, with `LoadLibrary`, `GetProcAddress` or `dlopen`
- when a function appeared in Windows, if Microsoft's data does not say so. The report counts these functions as "not checked", including those of DLLs that are not part of Windows
- functions that a file imports by number instead of by name. They are not counted
- when a function appeared in macOS, because there is no free data about it. There are two exceptions: LLVM documents the changes in the C++ library, and the open source project of Swift says when most of its libraries came. Crossbin does not know when single functions of Swift appeared
- which instructions of the processor a program uses. Crossbin only notices if a file for Linux, or a program in Go, says that it needs a newer processor
- the libraries of Linux that a program loads by itself, and whether those that every distribution offers, such as `libX11.so.6`, are installed. The report lists them as "not checked"
- whether a script tells a Linux program where its libraries are. The report says so if it matters
- who has signed a macOS file. Crossbin only notices if there is no signature, if the file was changed afterwards, if only a part of an app is signed, or if a program may not load a library because somebody else has signed it
- whether Windows and macOS trust the program after a download. For macOS, Apple has to notarise it
- mistakes in the program itself

For Linux, we compared the results with the tools that come with it. In 2338 files, among them those of Blender, FreeCAD, Neovim, OpenCV, PowerShell and VSCodium, Crossbin found the same newest version of glibc as `objdump`.

### Would it have found problems that users reported?

In December 2026 we searched GitHub for reports since 2020 that were solved, and have a message in the title that Windows, macOS or Linux shows if a program cannot start, such as "Library not loaded". For each system we took the ten most discussed ones, at most one for each project, and for macOS another one with as many comments as the tenth. The conditions were:

- The reason was a file that the project itself had released, and this file is still available.
- The problem also shows on the oldest systems that Crossbin includes by default, Windows 10 1809 and those with glibc 2.28.
- The project has small downloads.

Crossbin reports an error for the problem in 24 of these 31 releases. At first, it was three less. Then it learned to look into programs made with PyInstaller, such as Duino-Coin, into `.msi` files, such as that of Alacritty, and into installers made with NSIS, such as that of Crow Translate.

| System | Reports | Found | What was missing in those |
|---|---|---|---|
| Linux | 10 | 10 | a newer glibc: [mediasoup](https://github.com/versatica/mediasoup/issues/1089), [libxmljs](https://github.com/libxmljs/libxmljs/issues/596), [Topgrade](https://github.com/topgrade-rs/topgrade/issues/1095), [Neovim](https://github.com/neovim/neovim/issues/21261), [Algernon](https://github.com/xyproto/algernon/issues/53), [Viceroy](https://github.com/fastly/cli/issues/513), [ord](https://github.com/ordinals/ord/issues/1430), [Himalaya](https://github.com/pimalaya/himalaya/issues/356), [MuhammaraJS](https://github.com/julianhille/MuhammaraJS/issues/333), [Duino-Coin](https://github.com/duino-coin/duino-coin/issues/386) |
| macOS | 11 | 6 | a library of Homebrew: [MUSCLE](https://github.com/rcedgar/muscle/issues/21), [LabRecorder](https://github.com/labstreaminglayer/App-LabRecorder/issues/63), [SimpleX Chat](https://github.com/simplex-chat/simplex-chat/issues/1673), [ponyup](https://github.com/ponylang/ponyup/issues/117), [WABT](https://github.com/WebAssembly/wabt/issues/2413), [GitUI](https://github.com/gitui-org/gitui/issues/772) |
| Windows | 10 | 8 | the Visual C++ runtime: [ksnip](https://github.com/ksnip/ksnip/issues/743), [AppleWin](https://github.com/AppleWin/AppleWin/issues/962), [gallery-dl](https://github.com/mikf/gallery-dl/issues/3331), [Alacritty](https://github.com/alacritty/alacritty/issues/7561), [Crow Translate](https://github.com/crow-translate/crow-translate/issues/209); libraries of MinGW: [sqlc](https://github.com/sqlc-dev/sqlc/issues/3612), [qft](https://github.com/TudbuT/qft/issues/6); functions in a DLL of the package: [rtl_433](https://github.com/merbanan/rtl_433/issues/2298) |

It does not find the other seven:

| Report | Why the program did not start | What Crossbin says |
|---|---|---|
| [Uni Control Hub](https://github.com/rohitsangwan01/uni_control_hub/issues/7) | The installer does not bring the Visual C++ runtime | that it does not look into this installer, which was made with Inno Setup |
| [Prophet](https://github.com/meta/prophet/issues/2255) | The program finds the `tbb.dll` of another program | a warning that `tbb.dll` is missing |
| [AppleLoopEditor](https://github.com/Creme74/AppleLoopEditor/issues/1) | It is for Apple silicon, and the user had a Mac with Intel | the architecture. With `--contains macos-x64`, it reports an error |
| [NodeGui](https://github.com/nodegui/nodegui/issues/391) | It needs macOS 10.15, and the user had 10.13 | that it needs 10.15. With `--min-macos 10.13`, it reports an error |
| [bottom](https://github.com/ClementTsang/bottom/issues/2408) | It uses a function that the macOS it asks for does not have | that it does not check when functions of macOS appeared |
| [node-usb](https://github.com/node-usb/node-usb/issues/857) | It calls a function of a library that it does not link | nothing about it |
| [TorchRL](https://github.com/pytorch/rl/issues/1638) | PyTorch does not have a function that it needs | only that the libraries of PyTorch are not in the package |

These numbers are only a rough guide: they are few, and people discuss some kinds of problems more than others. Before that, we had chosen seven more reports because `crossbin check` is made for such problems, and it finds all of them: [uutils coreutils](https://github.com/uutils/coreutils/issues/10929), [pnpm](https://github.com/pnpm/pnpm/issues/18983), [Typst](https://github.com/typst/typst/issues/4242), [MeshPy](https://github.com/inducer/meshpy/issues/150), [pico-quick-toolchain](https://github.com/earlephilhower/pico-quick-toolchain/issues/30), [GHCup](https://github.com/haskell/ghcup-hs/issues/745) and [Erigon](https://github.com/erigontech/erigon/issues/9063).

For 16 of the 38 reports, we also checked a later release that solved the problem, and Crossbin reports no error for any of them. For the others, the later releases that we tried still have an error, often because they need a newer glibc than 2.28.

Later, we tried the warning about [names that promise another processor](../crates/crossbin-check/RULES.md#mac-misleading-name) on eight releases that users had reported for this: [age-plugin-yubikey](https://github.com/str4d/age-plugin-yubikey/issues/246), [chrome-discord-bridge](https://github.com/p00ya/chrome-discord-bridge/issues/1), [gtctl](https://github.com/GreptimeTeam/gtctl/issues/48), [kimchi](https://github.com/getkimchi/kimchi/issues/240), [Odin](https://github.com/odin-lang/Odin/issues/5845), [Piper](https://github.com/phyce/rl-natural-speech/issues/70), [Tauri](https://github.com/tauri-apps/tauri/issues/15193) and [tuicr](https://github.com/agavra/tuicr/issues/361). Crossbin gives it for all of them, after we had changed the rule for Odin. It does not give it for later releases of age-plugin-yubikey, gtctl and tuicr, which solved the problem. Of about 1300 other packages, programs and directories, only one got the warning, and its name is indeed wrong.

For the newer rules, about processors, permissions, signatures and Swift, we looked for more reports. Crossbin finds what was wrong in these eight releases: [DirectXShaderCompiler](https://github.com/microsoft/DirectXShaderCompiler/issues/5075) and [GocciaScript](https://github.com/frostney/GocciaScript/issues/1898) could not be started after unpacking, [wacli](https://github.com/openclaw/wacli/issues/581) needs a newer processor, macOS calls [Neothesia](https://github.com/PolyMeilex/Neothesia/issues/507) damaged, [JoeBro](https://github.com/joexk1/JoeBro/issues/5) must not load one of its libraries, [Fenestra](https://github.com/LinYuwei82/fenestra/issues/32) needs a library of Homebrew, and [omlx-connector](https://github.com/PsychQuant/omlx-connector/issues/41) and [ipatool](https://github.com/majd/ipatool/issues/53) need libraries of Swift that only newer versions of macOS have. For JoeBro, we had to correct the rule first.

At the end of 2026, we looked at eight reports from the last months, to see what Crossbin still misses. It already knew three of the problems: [OpenShell](https://github.com/ai-openshell/openshell/issues/2997) and [Reth](https://github.com/paradigmxyz/reth/issues/26747) need libraries that only the developers have, and for [Aorta](https://github.com/aarushvan/Aorta/issues/2) it warns that a library is missing. For another three, it got new checks: [Uptrace](https://github.com/uptrace/uptrace/issues/640) is written in Go and needs a processor with AVX2, [neolink](https://github.com/QuantumEntangledAndy/neolink/issues/439) contains a jemalloc that gives up on a Raspberry Pi 5, and in [PulsimGUI](https://github.com/lgili/PulsimGUI/issues/21), `strip` has damaged a library. Crossbin does not find the other two. [Enso](https://github.com/niraj-khatiwada/enso/issues/9) has an installer made with Inno Setup, for which the report says that the files inside were not checked. In [home-assistant-build-cli](https://github.com/balloob/home-assistant-build-cli/issues/158), only the parts in C need AVX, and the file does not say so.

Do you know a release that did not start, and Crossbin finds nothing? Please [report it](https://github.com/eseifert/crossbin/issues). `tools/known-failures.sh` repeats all this, so that no change to Crossbin loses one of these problems.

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
