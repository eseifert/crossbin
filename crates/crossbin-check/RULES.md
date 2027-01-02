# Rules

What `crossbin check` reports, and what to do about it. `crossbin explain RULE` prints the same text in the terminal.

Each finding has a rule and a severity:

- **error**: will not start, or not on every system that you asked for
- **warning**: may not start; the file alone cannot settle it
- **info**: worth knowing, nothing to do

What Windows loads only on first use (delay-loaded DLLs), and what macOS may leave out (weak libraries), gives a warning instead of an error.

## `win-vc-runtime`

*error.* The file needs a Visual C++ runtime such as `vcruntime140.dll` or `msvcp140.dll`. Windows does not have them until some program installs the "Visual C++ Redistributable".

Without the runtime, a window says "The code execution cannot proceed because VCRUNTIME140.dll was not found", or "The program can't start because VCRUNTIME140.dll is missing from your computer". Where nobody sees a window, such as on a build server, only the exit code 0xC0000135 tells it, which is -1073741515 as a decimal number.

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

`vcomp140.dll` (OpenMP) is an exception, because there is no static version of it.

Or ship the DLLs next to the program, or let your installer install the redistributable. For Python wheels, [delvewheel](https://github.com/adang1345/delvewheel) adds the DLLs.

## `win-debug-runtime`

*error.* The file needs the debug version of a runtime, such as `vcruntime140d.dll` or `ucrtbased.dll`. These exist only where Visual Studio is installed, and you may not ship them. Elsewhere, Windows says "The code execution cannot proceed because VCRUNTIME140D.dll was not found". Build in release mode, or remove the file if it got into the package by accident.

## `win-mingw-runtime`

*error.* The file needs a library of MinGW, such as `libstdc++-6.dll`, `libgcc_s_seh-1.dll` or `libwinpthread-1.dll`, which is not next to it. Windows then says "The code execution cannot proceed because libgcc_s_seh-1.dll was not found". Link the runtime statically, or ship the DLL.

| Compiler | Setting |
|---|---|
| GCC and Clang, also with CMake or Meson | environment variable `LDFLAGS="-static"` |
| Go | `go build -ldflags '-extldflags "-static"'` |
| Rust | environment variable `CXXSTDLIB_x86_64_pc_windows_gnu="static=stdc++"`, for C++ code that a build script compiles with the crate `cc`. `-C link-arg=-static` does not help |

## `win-host-runtime`

*info.* The file needs a runtime that comes with Python, Java or PHP. Nothing to do.

## `win-unknown-dll`

*warning.* The file needs a DLL that is neither in the package nor known as a part of Windows. If it is missing, Windows says "The code execution cannot proceed because … was not found". Ship it, or ignore the warning if something else installs it, such as a driver.

## `win-missing-function`

*error.* The file uses functions of a DLL in the package, but that DLL does not have them. Windows then says "The procedure entry point … could not be located in the dynamic link library …". Usually, the DLL comes from another version than the one that the program was linked with. Copy the DLLs from the installation that you build with, and all of them together.

If several files in the package have the name, only one of them has to fit, because the program decides where Windows looks first.

## `win-old-vc-runtime`

*warning.* The package has the Visual C++ runtime `msvcp140.dll`, but from an older version than the compiler that built the file. Microsoft [wants](https://learn.microsoft.com/en-us/cpp/porting/binary-compat-2015-2017) it to be at least as new. Otherwise programs may crash. A known case: files built with version 14.40 or later that use `std::mutex` crash with an older runtime.

Ship the DLLs that come with your compiler, from its directory `VC\Redist`. The number 14.40 belongs to Visual Studio 2022 17.10, 14.44 to 17.14.

## `win-wrong-architecture`

*error.* The file needs a DLL, but the one next to it is for another processor, for example for 32-bit programs. Windows then says "The application was unable to start correctly (0xc000007b)". Ship the DLL for the same architecture. Hybrid files (ARM64EC and ARM64X), which work for arm64 and x86-64, are not reported.

## `win-misleading-name`

*warning.* The name of a package or a file promises another processor than the program is for, such as `tool-windows-arm64.zip` with a program for x86-64. Usually, the build compiled for its own processor, or packed the wrong file. A program for ARM does not run on other computers. Windows 11 on ARM runs those for x86-64, but slower, and Windows 10 does not.

Where a program does not run, a window says "This app can't run on your PC". In a terminal, the message is "This version of … is not compatible with the version of Windows you're running" or "The specified executable is not a valid application for this OS platform".

Publish what was built for the promised processor, or correct the name. With `--contains windows-arm64`, `crossbin check` reports an error if there is no program for it, whatever the name is.

Crossbin only knows clear names of processors, such as `x86_64`, `amd64`, `x64`, `arm64`, `aarch64` and `i686`. `x86` can mean 32 or 64 bits, and `win64` any processor. It reports nothing in these cases:

- At least one program of the package fits the name.
- A program is for 32 bits, because Windows runs these on all processors, or it is an installer.
- The name starts with the processor or contains a word such as `cross` or `gcc`, because tools that build for another processor have such names.

## `win-missing-assembly`

*error* for programs, *warning* for libraries. The manifest of the file names a [side-by-side assembly](https://learn.microsoft.com/en-us/windows/win32/sbscs/about-side-by-side-assemblies-) that is neither in the package nor a part of Windows. Windows then says "The application has failed to start because its side-by-side configuration is incorrect". Wine starts it anyway.

An assembly is a directory `NAME` next to the program, with a file `NAME.manifest` that lists its DLLs. Ship this directory, or remove the dependency from the manifest of the program. Names such as `Microsoft.VC90.CRT` stand for the Visual C++ runtimes of 2005 and 2008, which come with their own redistributable.

## `win-old-common-controls`

*error.* The program uses a function such as `TaskDialogIndirect` that only version 6 of `comctl32.dll` has. Windows gives programs an older version unless their manifest asks for the new one, and then says that "the procedure entry point TaskDialogIndirect" or "the ordinal 345 could not be located". Without a window, only the exit code 0xC0000139 tells it. Wine starts the program anyway.

Add this to the manifest of the program:

```xml
<dependency>
  <dependentAssembly>
    <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0"
      processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
  </dependentAssembly>
</dependency>
```

If there is no manifest yet, put the lines between `<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">` and `</assembly>` into a file `app.manifest`:

| Compiler | How to add it |
|---|---|
| Visual C++ | linker options `/MANIFEST:EMBED /MANIFESTINPUT:app.manifest`. CMake takes the file as a source of the program |
| MinGW | a file `app.rc` with the line `1 24 "app.manifest"`, compiled with `windres` and linked |
| Rust | the crate [`embed-manifest`](https://crates.io/crates/embed-manifest) in `build.rs` |

## `win-missing-qt-plugin`

*error.* The program uses Qt, and the package has Qt's DLLs, but not the plugin `platforms\qwindows.dll`. Qt loads it by itself when the program starts, so no file mentions it. Without it, the program ends with "no Qt platform plugin could be initialized".

`windeployqt` from Qt copies it together with all DLLs and other plugins. If your program keeps the plugins in another directory, it needs a file `qt.conf` that says so, see [Qt's documentation](https://doc.qt.io/qt-6/windows-deployment.html). Crossbin only looks whether the package has the plugin, not whether it is in the right place.

## `win-api-too-new`

*error.* The file uses functions that Microsoft documents only for a newer Windows than `--min-windows`. If one of them is missing, Windows does not start the program at all. It says, for example, "The procedure entry point GetSystemTimePreciseAsFileTime could not be located in the dynamic link library KERNEL32.dll". Raise `--min-windows` if you do not support older versions. Otherwise look the function up while the program runs, with `GetProcAddress`.

## `win-subsystem-version`

*error.* The file itself says that it needs a newer Windows than `--min-windows`. Windows refuses to start it on anything older, and says that it "is not a valid Win32 application". PowerShell says "The specified executable is not a valid application for this OS platform". Lower the version with the linker's option `/SUBSYSTEM`, for example `/SUBSYSTEM:CONSOLE,10.0`.

## `win-cpu-too-new`

*error* or *warning*. The program is written in Go, and was built with `GOAMD64=v3` or `v4`, for processors with AVX2 or AVX-512. Windows 10 and 11 also run on computers without them, among them newer ones with an Intel Celeron or Pentium. There, the program stops right away: "This program can only be run on AMD64 processors with v3 microarchitecture support." It is only a *warning* for `v2`, as nearly all processors since 2011 have that. Build with `GOAMD64=v1`, which is also what Go does by itself, or offer both and say so in the names of the files.

Crossbin only sees this setting of Go. Programs in other languages can need a new processor, too, and then stop with the error 0xc000001d.

## `mac-min-version`

*error*, *warning* or *info*. The file asks for a certain version of macOS. This is

- an *error* if it is newer than `--min-macos`
- an *error* if the main program of an app asks for a newer version than `LSMinimumSystemVersion` in its `Info.plist`. macOS goes by the newer of the two, and does not open the app on anything older: "You can't use this version of the application … with this version of macOS"
- a *warning* if another file in the app is newer than `LSMinimumSystemVersion`, or a file in a Python wheel is newer than the version in its name (`macosx_11_0_arm64`)
- a *warning* if a library needs a newer version than the programs of its package. If there are none, it is compared with all files for the same architecture in the path that you gave. Only the first number counts, so 13.0 and 13.3 are the same
- a *warning* if it is the version of the SDK, and newer than macOS 11. Compilers choose that if nobody tells them another
- an *info* otherwise

With `--min-macos`, or a version in the name of a wheel or in `Info.plist`, only that version counts, and not those of other files. `--min-macos` is the most reliable way. Programs are not compared with each other.

An older macOS still loads libraries that ask for a newer one, and starts programs in a terminal. They only fail if they use something that it does not have, often with "Symbol not found" and "built for macOS 14.0 which is newer than running OS". Crossbin cannot see whether they do, so these are warnings, unless you ask for a version yourself.

Set the oldest version that you support when you build:

| Tool | Setting |
|---|---|
| Most compilers and build tools | environment variable `MACOSX_DEPLOYMENT_TARGET=11.0` |
| CMake | `-DCMAKE_OSX_DEPLOYMENT_TARGET=11.0` |
| Clang | `-mmacosx-version-min=11.0` |
| Go | Not possible. It depends on the version of Go: with 1.27, programs need macOS 13 |

## `mac-api-too-new`

*error* or *warning.* The file uses something from the C++ library, or a library of Swift, that the oldest macOS version does not have. There, macOS stops the program with "Symbol not found" or "Library not loaded". The oldest version is the one that the file itself, `Info.plist` or the name of the package promises, or `--min-macos` if that is newer.

The parts of C++ that this concerns most often:

| Part of C++ | macOS |
|---|---|
| `std::filesystem` | 10.15 |
| `std::to_chars` for floating-point numbers | 13.3 |
| `std::pmr` | 14.0 |
| `std::from_chars` for floating-point numbers | 26.0 |

Clang usually refuses to compile such code for an older macOS. It does not notice `std::pmr`, and it notices nothing if `_LIBCPP_DISABLE_AVAILABILITY` is defined or if the headers come from another LLVM than Apple's, for example from Homebrew.

Do without this part of C++, or build for the newer macOS:

```sh
export MACOSX_DEPLOYMENT_TARGET=14.0
```

These libraries of Swift came later than the others:

| Library | macOS |
|---|---|
| `libswift_Concurrency` | 12.0 |
| `libswift_StringProcessing`, `libswiftRegexBuilder`, `libswiftDistributed` | 13.0 |
| `libswiftObservation` | 14.0 |
| `libswiftSynchronization` | 15.0 |
| `libswiftCompatibilitySpan` | 26.0 |

Xcode copies `libswift_Concurrency` and `libswiftCompatibilitySpan` into apps for older versions, but neither Xcode nor `swift build` does this for programs for the command line. They start on the Mac that built them, because it is new enough or has Xcode. Ship the library next to the program, with the rpath `@loader_path`, or ask for the newer macOS in `Package.swift`, for example with `platforms: [.macOS(.v13)]`.

It is a warning if the file is a library or plugin without a program, which may bring the library of Swift along. Libraries that the file marks as optional are left out. Crossbin also does not report that macOS has no Swift at all before 10.14.4.

The data comes from [LLVM](https://github.com/llvm/llvm-project/blob/main/libcxx/lib/abi/CHANGELOG.TXT) and from the open source project of [Swift](https://github.com/swiftlang/swift/blob/main/lib/Basic/Platform.cpp). Nothing is known about other functions of macOS.

## `mac-no-version`

*warning.* The file does not say which version of macOS it needs. Pass `-platform_version` or `-macosx_version_min` to the linker.

## `mac-foreign-dylib`

*error.* The file needs a library from a place such as `/opt/homebrew`, which exists only where somebody has installed that library. On all other Macs, the program stops with "Library not loaded: /opt/homebrew/lib/libfoo.dylib" and "Reason: tried: … (no such file)". Link it statically, or ship it and change the path in the file:

```sh
install_name_tool -change /opt/homebrew/lib/libfoo.dylib @loader_path/libfoo.dylib FILE
```

`@loader_path` stands for the directory of `FILE`. On Linux, the program is called `llvm-install-name-tool` and comes with LLVM. If the library is already in the package, Crossbin prints the command with the right paths. Do this before you sign the file. LLVM's program keeps a signature without a certificate valid, but not one with a certificate. For Python wheels, [delocate](https://github.com/matthew-brett/delocate) does all this.

## `mac-missing-dylib`

*error* or *warning*. The file expects a library inside the package (`@rpath`, `@loader_path`, `@executable_path`), but it is not there. macOS then stops the program with "Library not loaded: @rpath/libfoo.dylib". Ship it, and add an rpath such as `@executable_path/../lib`. `@executable_path` stands for the directory of the running program, so helper programs in subdirectories need another path than the main program. If the library is somewhere else in the package, Crossbin prints a command that changes the path, see [`mac-foreign-dylib`](#mac-foreign-dylib).

It is only a *warning* if the package alone cannot settle it:

- One of the paths leads out of the package. npm, for example, installs packages side by side, and one of them can have the library of another.
- The file is a library, and something from outside of the package loads it: the package has no program, or is a wheel that asks for other packages. Extensions for PyTorch, for example, need its libraries, which are there as soon as Python has imported `torch`. This only applies to `@rpath`.
- The package has a library with exactly this name (`@rpath/libfoo.dylib`), but in a place where the file does not look. This works if something else has loaded the library before.
- No program in the package links the file that needs the library. It is a plugin or an extension then, and the programs start without it. As the library is missing for its developers, too, they have often left it out on purpose.

## `mac-broken-signature`

*error* for arm64, *warning* for Intel. The file was changed after it was signed: the signature has a hash of each part of the file, and at least one of them no longer fits. Macs with Apple silicon stop such code. In a terminal, this is only "zsh: killed" or "Killed: 9", and the crash report says "Code Signature Invalid". Macs with Intel processors only do so for some programs.

This happens if something edits the finished file, for example to replace a path or to add data. Sign the file after the last change, see [`mac-unsigned`](#mac-unsigned). The versions of `strip` and `install_name_tool` that come with LLVM update a signature without a certificate themselves.

Tests on GitHub's Macs do not notice this. Their System Integrity Protection is turned off, and they start such programs.

Crossbin does not check who has signed a file, or whether Apple has notarised it.

## `mac-duplicate-rpath`

*error.* The file has the same rpath more than once, and was built with the SDK of macOS 15 or later. macOS 15 and later refuse to load such files with the message "duplicate LC_RPATH". Which SDKs are affected depends on the version of macOS: 15.0 refuses everything from SDK 15.0 on, 15.4 from SDK 15.4 on, and macOS 26 from SDK 26 on. With older SDKs, duplicates do no harm.

Often one rpath comes from the build system and the other from a variable such as `LDFLAGS`. Pass each only once, or remove one from the finished file before you sign it:

```sh
install_name_tool -delete_rpath @loader_path/../lib FILE
```

## `mac-misleading-name`

*warning.* The name of a package or a file promises another processor than the program is for, such as `tool-macos-x86_64.tar.gz` with a program for arm64. Macs with Intel processors stop it with "Bad CPU type in executable". Macs with Apple silicon run programs for Intel, but only with Rosetta.

Compilers build for the processor of their own computer unless you tell them otherwise, and `macos-latest` of GitHub Actions is a Mac with Apple silicon. Name the target, for example with `cargo build --target x86_64-apple-darwin`, `GOARCH=amd64` or `clang -arch x86_64`, and pack the files that belong to it. With `--contains macos-x86_64`, `crossbin check` reports an error if there is no program for it, whatever the name is.

Which names Crossbin knows, and when it reports nothing, is explained for [`win-misleading-name`](#win-misleading-name).

## `mac-not-executable`

*error* or *warning*. The package does not mark the program as executable, so nobody can start it after unpacking. A double click on the app fails, and in a terminal, macOS says "Permission denied". This usually happens on the way from the compiler to the package, and is solved in the same way as for [`linux-not-executable`](#linux-not-executable).

## `mac-missing-symbol`

*error.* The file uses functions or data of a library in the package, but that library does not have them. macOS then stops the program with "Symbol not found". Usually, the library comes from another version than the one that the program was linked with. Copy the libraries from the installation that you build with, and all of them together.

## `mac-missing-qt-plugin`

*error.* The program uses Qt, and the package has Qt's libraries, but not the plugin `libqcocoa.dylib`. Qt loads it by itself when the program starts, so no file mentions it. Without it, the program ends with `Could not find the Qt platform plugin "cocoa"` and "no Qt platform plugin could be initialized". [`macdeployqt`](https://doc.qt.io/qt-6/macos-deployment.html) from Qt copies it to `Contents/PlugIns/platforms` in the app, together with all libraries.

## `mac-library-validation`

*error.* The program has a signature with the hardened runtime. macOS then only lets it load libraries that the same team has signed, and one that it needs at the start is signed by somebody else, or without a certificate. It ends with "Library not loaded" and "mapping process and mapped file (non-platform) have different Team IDs".

Often, only the program was signed, and the libraries in the package still have the signatures of the projects where they come from. Sign everything with the same certificate, first the libraries, then the program, and the app last. Without a certificate, there is no team, so macOS refuses even libraries that are signed in the same way: then leave out the hardened runtime, which is `--options runtime` of `codesign`. Only Apple's notarisation needs it.

If the program also has to load libraries of others, such as plugins, sign it with an entitlement that turns off this check:

```xml
<key>com.apple.security.cs.disable-library-validation</key><true/>
```

Crossbin follows the links between the files of the package. In programs made with PyInstaller, it also looks at the library of Python. It does not know which plugins a program loads later.

## `mac-unsealed-app`

*warning.* The main program of an app has a signature, but the app around it has none: `Contents/_CodeSignature/CodeResources` is missing. After a download, macOS says that the app "is damaged and can't be opened", and does not offer to open it anyway. On the computer where it was built, it starts.

Usually, nobody has signed anything. For Macs with Apple silicon, the linker gives each program a signature without a certificate, because they do not run without it, but it knows nothing about the app. Sign the whole app after the last change, see [`mac-unsigned`](#mac-unsigned). It does not need a certificate: macOS then still warns about the unknown developer, but users can allow the app in the settings under "Privacy & Security". Tauri does this with `"signingIdentity": "-"`, and electron-builder with `identity: "-"`.

An app without any signature, as for Macs with Intel processors, is not reported. Users can allow it in the same way.

## `mac-unsigned`

*error.* The file contains arm64 code without a signature. Macs with Apple silicon refuse to run it, and a terminal only says "zsh: killed" or "Killed: 9". A signature without a certificate is enough: `codesign -s - FILE` on macOS, or [`rcodesign sign FILE`](https://github.com/indygreg/apple-platform-rs) on Linux. Sign last, because later changes to the file make the signature invalid.

Tests on GitHub's Macs do not notice this. Their System Integrity Protection is turned off, and they start such programs.

Such a signature lets the program start, but macOS still blocks it after a download, unless Apple has notarised it.

## `linux-glibc-too-new`

*error.* The file uses functions of a newer glibc, the C library of most distributions, than the oldest one that has to work. Older systems refuse to start it with "version `GLIBC_2.34' not found". This is not about new features: everything built on a new distribution needs a new glibc. Programs linked with glibc 2.34, for example, never start with an older one.

The oldest version is the one in the name of a Python wheel (`manylinux_2_17_x86_64`), the one that a `.deb` file asks for (`libc6 (>= 2.31)`) or an `.rpm` file (`libc.so.6(GLIBC_2.31)(64bit)`, but only from 2.28 on, because RPM finds it by itself), the one from `--min-glibc`, or else 2.28. If there are two, the older one counts:

| glibc | Distributions |
|---|---|
| 2.28 | RHEL 8 and its relatives, such as Rocky Linux 8 |
| 2.31 | Ubuntu 20.04, Debian 11 |
| 2.34 | RHEL 9, Amazon Linux 2023 |
| 2.35 | Ubuntu 22.04 |
| 2.36 | Debian 12 |
| 2.39 | Ubuntu 24.04, RHEL 10 |
| 2.41 | Debian 13 |

Build with an old glibc. The result runs with all newer ones:

| Language | How |
|---|---|
| C and C++ | In a container with an old distribution, such as `quay.io/pypa/manylinux_2_28_x86_64`, which has a new GCC |
| Rust | [`cargo zigbuild --target x86_64-unknown-linux-gnu.2.28`](https://github.com/rust-cross/cargo-zigbuild), or `--target x86_64-unknown-linux-musl` for a program that needs no glibc at all |
| Go | `CGO_ENABLED=0`, for a program that needs no glibc at all |
| Python wheels | [cibuildwheel](https://cibuildwheel.pypa.io), which uses the containers from above |

If a `.deb` or `.rpm` file is only meant for newer systems, let it ask for the version that it needs. `dpkg-shlibdeps` and `rpmbuild` do this by themselves, but most other tools that make packages do not. There, add `libc6 (>= 2.34)` or `glibc >= 2.34` to the dependencies.

It is only a *warning* if glibc gives the version a name instead of a number, and Crossbin does not know since when it exists.

## `linux-libstdcxx-too-new`

*error.* The file needs a newer C++ library than systems with the [oldest glibc](#linux-glibc-too-new) have. They refuse to start it with "version `GLIBCXX_3.4.30' not found". The library `libstdc++.so.6` belongs to GCC, and every distribution has the one of its own GCC: RHEL 8 that of GCC 8, for example.

Link the library into the file:

```sh
export LDFLAGS="-static-libstdc++ -static-libgcc"
```

If several libraries of your package exchange C++ objects or exceptions, ship `libstdc++.so.6` and `libgcc_s.so.1` instead. The GCC in the containers of manylinux only uses what the old library has, and links the rest into the file.

## `linux-wrong-library`

*error.* The file needs a certain version of a library, and the library in the package does not offer it. Linux refuses to start the program with "version … not found". Usually, the library comes from another build than the one that the file was linked with. Copy the libraries from the system that you build on, and all of them together.

## `linux-missing-library`

*warning.* The file needs a library that is neither in the package nor on all distributions under the same name. If it is not there, the program does not start: "cannot open shared object file". Many libraries have other names on other distributions. OpenSSL, for example, is `libssl.so.3` on new systems and `libssl.so.1.1` on older ones.

Link the library statically, or ship it and tell the file where to look. `$ORIGIN` stands for the directory of the file:

```sh
export LDFLAGS="-Wl,-rpath,'\$\$ORIGIN/../lib'"
```

This is for Makefiles, which turn `$$` into `$`. For a finished file, use `patchelf --set-rpath '$ORIGIN/../lib' FILE`. For Python wheels, [auditwheel](https://github.com/pypa/auditwheel) does all this.

It is only a warning, because something else may install the library: a package manager, or the driver of a graphics card for names such as `libcuda.so.1`.

If the message names a file in the package, the library is there, but under another name. The loader looks for exactly the name that the program was linked with, which is the *soname* of the library, such as `libfoo.so.1`. Usually, this is a link to `libfoo.so.1.2.3`, and got lost because the package was made with a tool that does not know links. Put the file into the package under this name.

Libraries such as `libX11.so.6` and `libGL.so.1` have the same name everywhere, but servers and containers often lack them. Crossbin lists them after `not checked`.

## `linux-foreign-library`

*error.* The file needs a library with its whole path, such as `/home/me/build/libfoo.so`. This path only exists on the computer that built it. On others, the program stops with "cannot open shared object file: No such file or directory". It happens if a library without a soname is given to the linker with its path. Build that library with `-Wl,-soname,libfoo.so`, or link it with `-L` and `-l`.

## `linux-foreign-interpreter`

*error.* The program names a loader that other computers do not have. Linux starts each program through such a file. Compilers from Nix, Guix or Conda write a path that only exists on such systems. All others say "No such file or directory", "not found" or "cannot execute: required file not found", depending on the shell, although the program is there. Build it with the compiler of a usual distribution, or change the path:

```sh
patchelf --set-interpreter /lib64/ld-linux-x86-64.so.2 FILE
```

It is only a *warning* if the path is relative, because the program starts as long as the current directory is the right one.

## `linux-needs-musl`

*warning.* The file was built for musl, the C library of Alpine Linux. Most other distributions have glibc instead, and there the program does not start. The shell says "No such file or directory", "not found" or "cannot execute: required file not found", although the program is there. For a library, the message is "libc.musl-x86_64.so.1: cannot open shared object file". If you build for musl on purpose, write `musl` or `alpine` into the name of the package or directory, so that people take the right one. Crossbin then says nothing.

A program that is linked statically with musl runs everywhere. Rust does this for `x86_64-unknown-linux-musl`, and GCC with `-static`.

## `linux-needs-fuse2`

*warning.* The AppImage needs the library `libfuse.so.2`, which many new distributions no longer install, such as Ubuntu since 22.04. There, the AppImage only says "AppImages require FUSE to run".

Every AppImage begins with a small program, the runtime, and the [new one](https://github.com/AppImage/type2-runtime) needs no library. The current [appimagetool](https://github.com/AppImage/appimagetool) uses it by itself. It replaces the one from AppImageKit, which is no longer developed. With the old one, users can install `libfuse2` (`libfuse2t64` since Ubuntu 24.04), or start the AppImage with `--appimage-extract-and-run`.

## `linux-misleading-name`

*warning.* The name of a package or a file promises another processor than the program is for, such as `tool-linux-arm64.tar.gz` with a program for x86-64. It stops with "Exec format error" on the computers that the package is meant for. Usually, the build compiled for its own processor, or packed the wrong file.

Name the target, for example with `cargo build --target aarch64-unknown-linux-gnu` or `GOARCH=arm64`, and pack the files that belong to it. With `--contains linux-arm64`, `crossbin check` reports an error if there is no program for it, whatever the name is.

Which names Crossbin knows, and when it reports nothing, is explained for [`win-misleading-name`](#win-misleading-name).

## `linux-not-executable`

*error* or *warning*. The package does not mark the program as executable, so nobody can start it after unpacking: "Permission denied". It is an *error* if no program for the same system has the mark. Otherwise, it is a *warning*, because the other programs may add it before they start this one, and so may Python and npm. Usually, the mark got lost before packing:

- [`actions/upload-artifact`](https://github.com/actions/upload-artifact#permission-loss) of GitHub does not keep it. Pack the files before you upload them, or set it again after the download.
- Windows does not have it, so most tools there cannot write it into a package, such as `Compress-Archive` of PowerShell. Pack on Linux or macOS.

```sh
chmod +x mytool
tar -czf mytool.tar.gz mytool
```

Crossbin looks at `.tar` and `.zip` files of all kinds, `.deb` and `.rpm`. It says nothing about packages that also contain programs for Windows, or that something else unpacks, such as `.jar` and `.nupkg`. Files that only tools open do not need the mark, such as `firmware.elf`, `mytool.debug` and `vmlinux`. It says nothing about files in directories either, as they may get the mark later.

## `linux-executable-stack`

*error* or *warning*. The library asks for a stack that may contain code. glibc 2.41 and later refuse to load such a library into a running program: "cannot enable executable stack". It is an *error* if no other file in the package names the library, because then only a running program can load it, as Python does with its modules. Otherwise, it is a *warning*.

Hardly any library needs this on purpose. Mostly, a file in assembly language does not say that it can do without. Add this line to it:

```asm
.section .note.GNU-stack,"",%progbits
```

Or pass `-Wl,-z,noexecstack` when linking. For a finished file, use `patchelf --clear-execstack FILE`.

## `linux-cpu-too-new`

*error* or *warning*. The file asks for a processor that not everybody has. On all others, glibc 2.33 and later refuse to load it: "CPU ISA level is lower than required". Programs in Go check it themselves: "This program can only be run on AMD64 processors with v3 microarchitecture support." It is an *error* if the processor needs AVX2 (`x86-64-v3`) or AVX-512 (`x86-64-v4`), which many computers do not have, among them small servers with an Intel Celeron. It is only a *warning* for `x86-64-v2`, as nearly all processors since 2011 have that, but some virtual machines do not offer it.

In Go, this comes from the setting `GOAMD64`. Build with `GOAMD64=v1`, which is also what Go does by itself.

In other languages, most often nobody asked for this. The linker takes the mark from any part of the program, and some systems have it in the few lines that start every C program. On GitHub, this is so for `ubuntu-26.04`, and with it `ubuntu-latest` [since November 2026](https://github.com/actions/runner-images/issues/15409). Programs in Go, Rust and Python get the mark there, too, if they link the C library. Build on an older image, which also makes the program run with an older glibc:

```yaml
runs-on: ubuntu-24.04
```

A container of Ubuntu 26.04 does not have this setting. RHEL 9 builds for `x86-64-v2`, and RHEL 10 for `x86-64-v3`. Otherwise, look for `-march=native` or `-march=x86-64-v3` in the flags of the compiler. `readelf -n FILE` shows the mark as "x86 ISA needed".

Crossbin only sees the mark, not the instructions. A program without it can still need a new processor, and stops with "Illegal instruction" on others.

## `linux-page-size`

*error.* The file only works with small memory pages. The size of these parts of the memory differs between ARM systems: mostly 4 KiB, but 16 KiB on a Raspberry Pi 5 and on Macs with Asahi Linux, and 64 KiB with RHEL 8 and on some servers. A file that was linked for small pages does not start with larger ones. A program only says "Segmentation fault" there. For a library, the message is "ELF load command address/offset not page-aligned", or "ELF load command alignment not page-aligned" with an older glibc. Link the file for the largest, which works with all of them:

```sh
export LDFLAGS="-Wl,-z,max-page-size=65536"
```

GCC and Clang do this by themselves for arm64, unless the build says something else.

Many programs contain [jemalloc](https://jemalloc.net), which manages their memory. It is built for one size, and ends the program if the system has larger pages: "<jemalloc>: Unsupported system page size". Without a setting, it takes the size of the computer that builds it, which is 4 KiB on GitHub's ARM machines. For the crate `tikv-jemallocator`, set `JEMALLOC_SYS_WITH_LG_PAGE=16`, and otherwise pass `--with-lg-page=16` to its script `configure`. Crossbin reads the size from the code that compares it.

If the message says that the file *is damaged*, no system can load it, whatever its processor. For a library, glibc says "ELF load command address/offset not page-aligned". This happens if `strip` changes a file after `patchelf`, for example the libraries in wheels of numpy. Versions 2.40 and 2.41 of `strip` do it, and 2.42 no longer does. Leave such files as they are. In PyInstaller, turn off the option `strip`.

## `linux-missing-qt-plugin`

*error.* The program uses Qt, and the package has Qt's libraries, but not one of the plugins `libqxcb.so` and `libqwayland.so`. Qt loads them by itself when the program starts, so no file mentions them. Without them, it stops with "no Qt platform plugin could be initialized". Copy the directory `plugins/platforms` of Qt, or use a tool that does it, such as [linuxdeploy](https://github.com/linuxdeploy/linuxdeploy) with its plugin for Qt.
