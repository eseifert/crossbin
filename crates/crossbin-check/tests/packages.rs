// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Checks directories and archives as a whole.

mod binaries;
#[path = "binaries/pyinstaller.rs"]
mod pyinstaller;

use std::{
    fs,
    io::{Cursor, Write},
    path::Path,
};

use binaries::{
    elf,
    macho::{self, ARM64, ID_DYLIB, LOAD_DYLIB, RPATH, X86_64},
    pe,
};
use crossbin_check::{Checked, Error, Finding, Gap, Needs, Options, Severity, Version, check_all};
use flate2::{Compression, write::GzEncoder};
use pyinstaller::pyinstaller;
use tempfile::TempDir;

type File<'a> = (&'a str, Vec<u8>);

fn directory(files: &[File<'_>]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, data) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    dir
}

/// A ZIP file. People can start those that `executable` picks by name.
fn zip_with(files: &[File<'_>], executable: impl Fn(&str) -> bool) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in files {
        let mode = if executable(name) { 0o755 } else { 0o644 };
        // Also if the test runs on Windows, where the permissions would not count.
        let options = zip::write::SimpleFileOptions::default()
            .system(zip::System::Unix)
            .unix_permissions(mode);
        zip.start_file(*name, options).unwrap();
        zip.write_all(data).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

fn zip(files: &[File<'_>]) -> Vec<u8> {
    zip_with(files, |_| true)
}

fn tar(files: &[File<'_>]) -> Vec<u8> {
    tar_with(files, 0o755)
}

fn tar_with(files: &[File<'_>], mode: u32) -> Vec<u8> {
    let mut tar = tar::Builder::new(Vec::new());
    for (name, data) in files {
        let mut header = tar::Header::new_gnu();
        header.set_mode(mode);
        header.set_size(data.len() as u64);
        tar.append_data(&mut header, name, &data[..]).unwrap();
    }
    tar.into_inner().unwrap()
}

fn tar_gz(files: &[File<'_>]) -> Vec<u8> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(&tar(files)).unwrap();
    gz.finish().unwrap()
}

fn gem(files: &[File<'_>]) -> Vec<u8> {
    tar(&[("metadata.gz", vec![]), ("data.tar.gz", tar_gz(files))])
}

/// Path below `dir`, rule and severity of every finding.
fn findings(dir: &Path, checked: &Checked) -> Vec<(String, &'static str, Severity)> {
    let mut all = Vec::new();
    for report in &checked.reports {
        let path = report.path.strip_prefix(dir).unwrap().to_str().unwrap();
        // Windows separates directories with the other slash.
        let path = path.replace('\\', "/");
        all.extend(
            report
                .findings
                .iter()
                .map(|f| (path.clone(), f.rule, f.severity)),
        );
    }
    all
}

fn found(files: &[File<'_>]) -> Vec<(String, &'static str, Severity)> {
    let dir = directory(files);
    let checked = check_all(dir.path(), &Options::default());
    assert!(checked.failures.is_empty(), "{:?}", checked.failures);
    findings(dir.path(), &checked)
}

fn expect(path: &str, rule: &'static str, severity: Severity) -> (String, &'static str, Severity) {
    (path.to_owned(), rule, severity)
}

/// Rule and message of what is wrong with names.
fn misleading(files: &[File<'_>]) -> Vec<(&'static str, String)> {
    let dir = directory(files);
    let checked = check_all(dir.path(), &Options::default());
    let findings = checked.reports.into_iter().flat_map(|r| r.findings);
    findings
        .filter(|f| f.rule.ends_with("-misleading-name"))
        .map(|f| (f.rule, f.message))
        .collect()
}

fn linux_program(machine: u16) -> Vec<u8> {
    let file = elf::File {
        machine,
        interpreter: "/lib/ld-linux.so.1",
        ..Default::default()
    };
    file.build()
}

#[test]
fn notices_programs_that_nobody_can_start() {
    let linux = || linux_program(elf::X86_64);
    let mac = || macho::build(X86_64, &[]);
    let library = || elf::File::default().build();
    let error = |path, rule| expect(path, rule, Severity::Error);
    let warning = |path, rule| expect(path, rule, Severity::Warning);
    let check = |name, package| {
        let mut found = found(&[(name, package)]);
        found.retain(|(_, rule, _)| rule.ends_with("-not-executable"));
        found
    };

    let files = [("bin/a", linux()), ("lib/a.so", library())];
    assert_eq!(check("a.tar", tar(&files)), []);
    let lost = check("a.tar", tar_with(&files, 0o644));
    assert_eq!(lost, [error("a.tar/bin/a", "linux-not-executable")]);
    let files = [("A.app/Contents/MacOS/a", mac())];
    let lost = check("a.zip", zip_with(&files, |_| false));
    let path = "a.zip/A.app/Contents/MacOS/a";
    assert_eq!(lost, [error(path, "mac-not-executable")]);

    // The other one may add the permission before it starts this one.
    let files = [("a", linux()), ("helper", linux())];
    let lost = check("a.zip", zip_with(&files, |name| name == "a"));
    assert_eq!(lost, [warning("a.zip/helper", "linux-not-executable")]);
    // A program for another system cannot.
    let files = [("linux/a", linux()), ("mac/a", mac())];
    let lost = check("a.zip", zip_with(&files, |name| name == "mac/a"));
    assert_eq!(lost, [error("a.zip/linux/a", "linux-not-executable")]);

    // So may Python and npm.
    let lost = check("a.whl", zip_with(&[("a", linux())], |_| false));
    assert_eq!(lost, [warning("a.whl/a", "linux-not-executable")]);
    let files = [
        ("package/a", linux()),
        ("package/package.json", b"{}".into()),
    ];
    let lost = check("a.tar", tar_with(&files, 0o644));
    assert_eq!(lost, [warning("a.tar/package/a", "linux-not-executable")]);

    // Only tools open firmware, kernels and debug symbols.
    let files = ["a.elf", "a.debug", "vmlinux-7.4"].map(|name| (name, linux()));
    assert_eq!(check("a.tar", tar_with(&files, 0o644)), []);

    // Java unpacks files by itself, and Windows starts everything.
    assert_eq!(check("a.jar", zip_with(&[("a", linux())], |_| false)), []);
    let files = [("a.exe", pe::build(&[], (6, 0))), ("a", linux())];
    assert_eq!(check("a.zip", zip_with(&files, |_| false)), []);
}

#[test]
fn notices_apps_that_are_only_signed_in_part() {
    let signed = || macho::build(X86_64, &[macho::versions(11, 14), macho::signature()]);
    let unsigned = || macho::build(X86_64, &[macho::versions(11, 14)]);
    let found = |files: &[File<'_>]| {
        let mut found = found(files);
        found.retain(|(_, _, severity)| *severity != Severity::Info);
        found
    };
    let main = "A.app/Contents/MacOS/a";
    let info = ("A.app/Contents/Info.plist", b"<plist/>".to_vec());
    let seal = ("A.app/Contents/_CodeSignature/CodeResources", Vec::new());
    let finding = |path| expect(path, "mac-unsealed-app", Severity::Warning);

    let files = [info.clone(), (main, signed())];
    let path = "a.zip/A.app/Contents/MacOS/a";
    assert_eq!(found(&[("a.zip", zip(&files))]), [finding(path)]);
    // The same on disk.
    assert_eq!(found(&files), [finding(main)]);

    let fine = |files: &[File<'_>]| assert_eq!(found(&[("a.zip", zip(files))]), []);
    fine(&[info.clone(), seal, (main, signed())]);
    // Users may open an app without any signature.
    fine(&[info.clone(), (main, unsigned())]);
    let helper = "A.app/Contents/MacOS/helper";
    fine(&[info.clone(), (main, unsigned()), (helper, signed())]);
    // These are no apps, or not their main program.
    fine(&[(main, signed())]);
    fine(&[info, ("A.app/Contents/Resources/a", signed())]);
    fine(&[("a", signed())]);
}

#[test]
fn notices_libraries_of_another_team() {
    const RUNTIME: u32 = 0x10000;
    let main = |signer| {
        let library = macho::path(macho::LOAD_DYLIB, "@executable_path/a.dylib");
        let commands = [macho::versions(11, 14), library];
        macho::signed(macho::build, X86_64, &commands, signer)
    };
    let library = |name: &str, team, needs: &[&str]| {
        let mut commands = vec![macho::versions(11, 14), macho::path(macho::ID_DYLIB, name)];
        commands.extend(
            needs
                .iter()
                .map(|path| macho::path(macho::LOAD_DYLIB, path)),
        );
        macho::signed(macho::library, X86_64, &commands, (0, team, ""))
    };
    let check = |files: &[File<'_>]| {
        let mut found = found(files);
        found.retain(|(_, _, severity)| *severity != Severity::Info);
        found
    };
    let refused = || [expect("main", "mac-library-validation", Severity::Error)];
    let a = |team| ("a.dylib", library("a.dylib", team, &[]));

    let strict = || ("main", main((RUNTIME, "ONE", "")));
    assert_eq!(check(&[strict(), a("ONE")]), []);
    assert_eq!(check(&[strict(), a("TWO")]), refused());
    assert_eq!(check(&[strict(), a("")]), refused());
    // Nobody signed any of them with a certificate.
    let nobody = ("main", main((RUNTIME, "", "")));
    assert_eq!(check(&[nobody, a("")]), refused());
    // Xcode adds this for debuggers, which changes nothing.
    let debug = "<key>com.apple.security.get-task-allow</key><true/>";
    let nobody = ("main", main((RUNTIME, "", debug)));
    assert_eq!(check(&[nobody, a("")]), refused());
    // Through another library.
    let through = library("a.dylib", "ONE", &["@loader_path/b.dylib"]);
    let b = ("b.dylib", library("b.dylib", "TWO", &[]));
    assert_eq!(check(&[strict(), ("a.dylib", through), b]), refused());

    // The program may load everything.
    let lax = ("main", main((0, "ONE", "")));
    assert_eq!(check(&[lax, a("TWO")]), []);
    let right = "<key>com.apple.security.cs.disable-library-validation</key><true/>";
    let allowed = ("main", main((RUNTIME, "ONE", right)));
    assert_eq!(check(&[allowed, a("TWO")]), []);
}

#[test]
fn skips_files_for_ios() {
    let ios = macho::for_platform(2, 17, 18);
    let file = |versions: &[Vec<u8>]| macho::build(X86_64, versions);
    let count = |files: &[File<'_>]| {
        let dir = directory(files);
        let checked = check_all(dir.path(), &Options::default());
        assert!(checked.failures.is_empty(), "{:?}", checked.failures);
        checked.reports.len()
    };
    assert_eq!(count(&[("a", file(std::slice::from_ref(&ios)))]), 0);
    // Some libraries are for both.
    assert_eq!(count(&[("a", file(&[ios, macho::versions(11, 14)]))]), 1);
}

#[test]
fn compares_names_with_processors() {
    let linux = || linux_program(elf::X86_64);
    let found = misleading(&[("tool-linux-arm64.tgz", tar_gz(&[("tool", linux())]))]);
    let message = "is for x86_64, but the name promises arm64: tool-linux-arm64.tgz";
    assert_eq!(found, [("linux-misleading-name", message.to_owned())]);

    let mac = macho::build(ARM64, &[]);
    let found = misleading(&[("tool-macos-intel.zip", zip(&[("tool", mac.clone())]))]);
    let message = "is for arm64, but the name promises i386 or x86_64: tool-macos-intel.zip";
    assert_eq!(found, [("mac-misleading-name", message.to_owned())]);

    let windows = pe::build(&[], (6, 0));
    let found = misleading(&[("tool-aarch64.exe", windows)]);
    let message = "is for x86_64, but the name promises arm64: tool-aarch64.exe";
    assert_eq!(found, [("win-misleading-name", message.to_owned())]);

    let wrong = |name| misleading(&[(name, zip(&[("tool", linux())]))]).len() == 1;
    for name in [
        "tool-1.0-py3-none-manylinux_2_28_aarch64.whl",
        "tool_linux_armv7l.zip",
        "Tool-Linux-ARM64.zip",
        "tool.i686.zip",
        "tool-linux-aarch_64.jar",
    ] {
        assert!(wrong(name), "{name}");
    }
    for name in [
        "tool-linux-x86.zip",
        "tool-linux-x86-64.zip",
        "tool-linux64.zip",
        "tool-linux-arm.zip",
        "tool-amd64-arm64.zip",
        "aarch64-linux-gnu-tools.zip",
        "gcc-aarch64-linux-gnu.zip",
        "warm64.zip",
    ] {
        assert!(!wrong(name), "{name}");
    }
}

#[test]
fn a_name_is_right_if_one_program_fits() {
    let name = "tool-arm64.zip";
    let program = || ("tool", linux_program(elf::X86_64));
    let library = |machine| {
        let file = elf::File {
            machine,
            soname: "libtool.so",
            ..Default::default()
        };
        ("libtool.so", file.build())
    };
    let count = |files: &[File<'_>]| misleading(&[(name, zip(files))]).len();
    assert_eq!(count(&[program()]), 1);
    let other = ("tool-for-arm", linux_program(elf::ARM64));
    assert_eq!(count(&[program(), other]), 0);
    // A library does not make the program work, and is not wrong itself.
    assert_eq!(count(&[program(), library(elf::ARM64)]), 1);
    assert_eq!(count(&[program(), library(elf::X86_64)]), 1);
    assert_eq!(count(&[library(elf::X86_64)]), 1);
    assert_eq!(count(&[library(elf::ARM64)]), 0);

    let universal = [ARM64, X86_64].map(|cpu| (cpu, macho::build(cpu, &[])));
    assert_eq!(count(&[("tool", macho::universal(&universal))]), 0);
    // A driver for the graphics of Intel, which also exists for ARM.
    let driver = ("libvulkan_intel.so", library(elf::ARM64).1);
    assert_eq!(misleading(&[driver]), []);
}

#[test]
fn windows_programs_can_work_with_other_processors() {
    let with_machine = |machine: u16| {
        let mut file = pe::build(&[], (6, 0));
        file[0x44..0x46].copy_from_slice(&machine.to_le_bytes());
        file
    };
    let count = |file| misleading(&[("tool-arm64.zip", zip(&[("tool.exe", file)]))]).len();
    assert_eq!(count(with_machine(0x8664)), 1);
    assert_eq!(count(with_machine(0xaa64)), 0);
    // For 32 bits, and what .NET writes into libraries for Linux on x86-64.
    assert_eq!(count(with_machine(0x014c)), 0);
    assert_eq!(count(with_machine(0xfd1d)), 0);
    assert_eq!(count(pe::hybrid(pe::build(&[], (6, 0)))), 0);
}

#[test]
fn plugins_use_the_dlls_next_to_the_program() {
    let program = pe::build(&[("Qt6Core.dll", &[]), ("VCRUNTIME140.dll", &[])], (6, 0));
    let plugin = pe::library(&["qt6core.dll", "vcruntime140.dll", "vcomp140.dll"]);
    let files = [
        ("app/tool.exe", program.clone()),
        ("app/Qt6Core.dll", pe::library(&[])),
        ("app/vcruntime140.dll", pe::library(&[])),
        ("app/plugins/deep/filter.dll", plugin),
        // A second program does not look into the directory of the first one.
        ("helper/helper.exe", program),
    ];
    assert_eq!(
        found(&files),
        [
            expect(
                "app/plugins/deep/filter.dll",
                "win-vc-runtime",
                Severity::Error
            ),
            expect("helper/helper.exe", "win-vc-runtime", Severity::Error),
            expect("helper/helper.exe", "win-unknown-dll", Severity::Warning),
        ]
    );
}

#[test]
fn compares_programs_with_the_dlls_of_the_package() {
    let program = || pe::build(&[("a.dll", &["one", "two"])], (6, 0));
    let dll = |functions: &[&str]| pe::export(pe::library(&[]), functions);
    let missing = |path| expect(path, "win-missing-function", Severity::Error);
    let wrong = |path| expect(path, "win-wrong-architecture", Severity::Error);

    let both = dll(&["one", "two", "three"]);
    assert_eq!(
        found(&[("app.exe", program()), ("A.DLL", both.clone())]),
        []
    );
    let old = found(&[("app.exe", program()), ("A.DLL", dll(&["one"]))]);
    assert_eq!(old, [missing("app.exe")]);
    let arm = pe::for_arm(both.clone());
    let other = found(&[("app.exe", program()), ("a.dll", arm.clone())]);
    assert_eq!(other, [wrong("app.exe")]);
    let hybrid = pe::hybrid(arm.clone());
    assert_eq!(found(&[("app.exe", program()), ("a.dll", hybrid)]), []);
    // Nobody knows what is in there.
    assert_eq!(
        found(&[("app.exe", program()), ("a.dll", b"text".into())]),
        []
    );

    // Plugins use the DLL next to the program or their own, so one has to fit.
    let mut plugin = program();
    plugin[0x57] = 0x20;
    let app = || ("app.exe", pe::build(&[], (6, 0)));
    let with = |near: &Vec<u8>, own: &Vec<u8>| {
        found(&[
            app(),
            ("a.dll", near.clone()),
            ("plugins/b.dll", plugin.clone()),
            ("plugins/a.dll", own.clone()),
        ])
    };
    assert_eq!(with(&both, &dll(&[])), []);
    assert_eq!(with(&dll(&[]), &both), []);
    assert_eq!(with(&both, &arm), []);
    assert_eq!(with(&dll(&[]), &arm), [missing("plugins/b.dll")]);
    // Something else must load this plugin, as the program cannot.
    let alone = [app(), ("a.dll", arm), ("plugins/b.dll", plugin.clone())];
    assert_eq!(found(&alone), []);
}

#[test]
fn compares_the_runtime_with_the_compiler() {
    let program = |minor| {
        let mut file = pe::build(&[("MSVCP140.dll", &[])], (6, 0));
        (file[0x5a], file[0x5b]) = (14, minor);
        // The mark of Microsoft's linker. The section has to stay in its place.
        file.splice(0x40..0x40, *b"Rich\0\0\0\0");
        file.drain(0x200..0x208);
        file[0x3c] = 0x48;
        file
    };
    let runtime = |minor| {
        let mut file = pe::export(pe::library(&[]), &[]);
        file.extend([0xbd, 0x04, 0xef, 0xfe, 0, 0, 1, 0, minor, 0, 14, 0]);
        file
    };
    let with = |compiler, version| {
        found(&[
            ("app.exe", program(compiler)),
            ("msvcp140.dll", runtime(version)),
        ])
    };
    let old = expect("app.exe", "win-old-vc-runtime", Severity::Warning);
    assert_eq!(with(40, 38), [old]);
    assert_eq!(with(40, 40), []);
    assert_eq!(with(29, 40), []);
}

#[test]
fn knows_what_the_host_of_a_library_brings_along() {
    let runtime = || pe::library(&["VCRUNTIME140.dll"]);
    let files = [
        ("a.gem", gem(&[("lib/x.dll", runtime())])),
        ("b.jar", zip(&[("x.dll", runtime())])),
        ("c.whl", zip(&[("x.dll", runtime())])),
        ("d.zip", zip(&[("x.dll", runtime())])),
        // Python does not have the C++ library, and programs run without Python.
        ("e.whl", zip(&[("x.dll", pe::library(&["MSVCP140.dll"]))])),
        (
            "f.whl",
            zip(&[("x.exe", pe::build(&[("VCRUNTIME140.dll", &[])], (6, 0)))]),
        ),
        (
            "g/x.pyd",
            pe::library(&["python314.dll", "VCRUNTIME140.dll"]),
        ),
        (
            "h/php_x.dll",
            pe::library(&["php8ts.dll", "VCRUNTIME140.dll"]),
        ),
        (
            "i/x.so",
            pe::library(&["x64-ucrt-ruby400.dll", "VCRUNTIME140.dll"]),
        ),
        ("j/x.node", pe::library(&["node.exe", "VCRUNTIME140.dll"])),
    ];
    let host = "win-host-runtime";
    let missing = "win-vc-runtime";
    let mut all = found(&files);
    all.sort();
    assert_eq!(
        all,
        [
            expect("a.gem/lib/x.dll", missing, Severity::Error),
            expect("b.jar/x.dll", host, Severity::Info),
            expect("c.whl/x.dll", host, Severity::Info),
            expect("d.zip/x.dll", missing, Severity::Error),
            expect("e.whl/x.dll", missing, Severity::Error),
            expect("f.whl/x.exe", missing, Severity::Error),
            expect("g/x.pyd", host, Severity::Info),
            expect("h/php_x.dll", host, Severity::Info),
            expect("i/x.so", missing, Severity::Error),
            expect("j/x.node", missing, Severity::Error),
        ]
    );
}

#[test]
fn finds_the_dlls_of_assemblies() {
    let program = pe::build(&[("Core.dll", &[]), ("other.dll", &[])], (6, 0));
    let program = pe::with_manifest(program, 1, &["Tool.Shared"]);
    let manifest = r#"<assembly><assemblyIdentity name="tool.shared"/><file name="core.dll"/>"#;
    let files = [
        // Programs without the manifest do not know about the directory.
        ("app/helper.exe", pe::build(&[("core.dll", &[])], (6, 0))),
        ("app/tool.exe", program),
        ("app/tool.shared/Tool.Shared.manifest", manifest.into()),
        ("app/tool.shared/core.dll", pe::library(&[])),
        // The manifest does not name it, so Windows does not find it.
        ("app/tool.shared/other.dll", pe::library(&[])),
        ("app/plugins/plugin.dll", pe::library(&["core.dll"])),
    ];
    let expected = [
        expect("app/helper.exe", "win-unknown-dll", Severity::Warning),
        expect("app/tool.exe", "win-unknown-dll", Severity::Warning),
    ];
    assert_eq!(found(&files), expected);
    let archive = [("tool.zip", zip(&files))];
    let expected =
        expected.map(|(path, rule, severity)| ("tool.zip/".to_owned() + &path, rule, severity));
    assert_eq!(found(&archive), expected);
}

#[test]
fn notices_what_is_wrong_with_a_manifest() {
    const CONTROLS: &str = "Microsoft.Windows.Common-Controls";
    let program = || pe::build(&[("comctl32.dll", &["TaskDialogIndirect"])], (6, 0));
    let external =
        format!("<dependentAssembly><assemblyIdentity name=\"{CONTROLS}\"/></dependentAssembly>");
    let files = [
        ("a.exe", program()),
        ("b.exe", pe::with_manifest(program(), 1, &[CONTROLS])),
        // Windows ignores the second number for programs.
        ("c.exe", pe::with_manifest(program(), 2, &[CONTROLS])),
        ("d.exe", program()),
        ("d.exe.manifest", external.into()),
        ("e.dll", pe::with_manifest(pe::library(&[]), 2, &["Gone"])),
        (
            "f.exe",
            pe::with_manifest(program(), 1, &[CONTROLS, "Gone", "../a"]),
        ),
    ];
    assert_eq!(
        found(&files),
        [
            expect("a.exe", "win-old-common-controls", Severity::Error),
            expect("c.exe", "win-old-common-controls", Severity::Error),
            expect("e.dll", "win-missing-assembly", Severity::Warning),
            expect("f.exe", "win-missing-assembly", Severity::Error),
            expect("f.exe", "win-missing-assembly", Severity::Error),
        ]
    );
}

#[test]
fn finds_what_delvewheel_has_added() {
    let needs = |dll| pe::library(&[dll, "VCRUNTIME140.dll"]);
    let wheel = |dll| {
        zip(&[
            ("tool/core.pyd", needs(dll)),
            ("tool.libs/msvcp140-0123.dll", pe::library(&[])),
        ])
    };
    let host = expect("x.whl/tool/core.pyd", "win-host-runtime", Severity::Info);
    let missing = expect("x.whl/tool/core.pyd", "win-unknown-dll", Severity::Warning);
    let good = found(&[("x.whl", wheel("msvcp140-0123.dll"))]);
    assert_eq!(good, std::slice::from_ref(&host));
    let bad = found(&[("x.whl", wheel("msvcp140-4567.dll"))]);
    assert_eq!(bad, [missing, host]);
}

#[test]
fn tells_what_it_did_not_open() {
    let library = || pe::library(&[]);
    let files = [
        ("a.dll", library()),
        ("mytool.dmg", b"koly".to_vec()),
        ("mytool.pkg", b"xar!".to_vec()),
        (
            "b.zip",
            zip(&[("c.dll", library()), ("Setup.MSI", vec![0])]),
        ),
        ("notes.txt", b"mytool.dmg".to_vec()),
    ];
    let dir = directory(&files);
    let checked = check_all(dir.path(), &Options::default());
    let unopened: Vec<_> = (checked.unopened.iter())
        .map(|file| file.strip_prefix(dir.path()).unwrap().to_str().unwrap())
        .map(|file| file.replace('\\', "/"))
        .collect();
    assert_eq!(unopened, ["b.zip/Setup.MSI", "mytool.dmg", "mytool.pkg"]);
    assert_eq!((checked.reports.len(), checked.failures.len()), (2, 0));

    let checked = check_all(&dir.path().join("mytool.pkg"), &Options::default());
    assert!(matches!(checked.failures[..], [(_, Error::Unopened)]));
    let checked = check_all(&dir.path().join("notes.txt"), &Options::default());
    assert!(matches!(checked.failures[..], [(_, Error::Unsupported)]));
}

#[test]
fn opens_packages_inside_packages() {
    let library = || pe::library(&["VCRUNTIME140.dll"]);
    // Python has the runtime, and a wheel stays one wherever it is.
    let wheel = || zip(&[("a.pyd", library()), ("b.manifest", vec![])]);
    let inner = tar_gz(&[("a-1.0-cp314-cp314-win_amd64.whl", wheel())]);
    let deep = zip(&[("3.zip", zip(&[("4.zip", wheel())]))]);
    let deep = zip(&[("1.zip", zip(&[("2.zip", deep)]))]);
    let dir = directory(&[
        (
            "all.zip",
            zip(&[("wheels.tar.gz", inner), ("b.dll", library())]),
        ),
        (
            "bad.zip",
            zip(&[("damaged.jar", vec![1, 2, 3]), ("._notes.jar", vec![0, 5])]),
        ),
        ("deep.zip", deep),
    ]);
    let checked = check_all(dir.path(), &Options::default());
    let wheel = "all.zip/wheels.tar.gz/a-1.0-cp314-cp314-win_amd64.whl/a.pyd";
    let expected = [
        (
            "all.zip/b.dll".to_owned(),
            "win-vc-runtime",
            Severity::Error,
        ),
        (wheel.to_owned(), "win-host-runtime", Severity::Info),
    ];
    let mut found = findings(dir.path(), &checked);
    found.sort_by_key(|(path, ..)| path.len());
    assert_eq!(found, expected);

    let [(path, error)] = &checked.failures[..] else {
        panic!("{:?}", checked.failures);
    };
    assert_eq!(*path, dir.path().join("bad.zip").join("damaged.jar"));
    assert!(matches!(error, Error::Malformed(_)));
    let deepest = Path::new("deep.zip/1.zip/2.zip/3.zip/4.zip");
    let deepest = deepest.iter().collect::<std::path::PathBuf>();
    assert_eq!(checked.unopened, [dir.path().join(deepest)]);
}

#[test]
fn finds_libraries_inside_archives() {
    let library = |path| {
        macho::library(
            X86_64,
            &[macho::min_version(11), macho::path(LOAD_DYLIB, path)],
        )
    };
    let files = |path| {
        [
            ("./bin/plugin.so", library(path)),
            ("./lib/x.dylib", library("/usr/lib/libSystem.B.dylib")),
        ]
    };
    for (path, missing) in [
        ("@loader_path/../lib/x.dylib", false),
        ("@loader_path/x.dylib", true),
    ] {
        let rules = found(&[("x.tar.gz", tar_gz(&files(path)))]);
        let expected = expect(
            "x.tar.gz/bin/plugin.so",
            "mac-missing-dylib",
            Severity::Error,
        );
        assert_eq!(rules.contains(&expected), missing, "{path}");
    }
}

#[test]
fn follows_links_to_directories() {
    let needs = macho::path(LOAD_DYLIB, "@executable_path/lib/b.dylib");
    let program = macho::build(X86_64, &[needs]);
    let library = macho::library(X86_64, &[]);
    let files = [
        ("A.app/Contents/MacOS/a", program),
        ("A.app/Contents/Resources/lib/b.dylib", library),
    ];
    let rules = |links: &[(&str, &str)]| {
        // Without the zeros that end it.
        let mut tar = tar(&files);
        tar.truncate(tar.len() - 1024);
        let mut tar = tar::Builder::new(tar);
        let mut zip = zip::ZipWriter::new_append(Cursor::new(zip(&files))).unwrap();
        for (name, to) in links {
            let name = format!("A.app/Contents/MacOS/{name}");
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            tar.append_link(&mut header, &name, to).unwrap();
            let options = zip::write::SimpleFileOptions::default();
            let options = options.system(zip::System::Unix);
            zip.add_symlink(name, *to, options).unwrap();
        }
        let zip = zip.finish().unwrap().into_inner();
        let tar = tar.into_inner().unwrap();
        [("a.tar", tar), ("a.zip", zip)].map(|file| {
            let found = found(&[file]).into_iter().map(|(_, rule, _)| rule);
            found
                .filter(|rule| rule.ends_with("dylib"))
                .collect::<Vec<_>>()
        })
    };
    let missing = || vec!["mac-missing-dylib"];
    let fine = Vec::<&str>::new;
    assert_eq!(rules(&[]), [missing(), missing()]);
    assert_eq!(rules(&[("lib", "../Resources/lib")]), [fine(), fine()]);
    let twice = [("lib", "current"), ("current", "../Resources/lib")];
    assert_eq!(rules(&twice), [fine(), fine()]);
    // These lead to nothing.
    let wrong = [("lib", "../Resources")];
    assert_eq!(rules(&wrong), [missing(), missing()]);
    let circle = [("lib", "current"), ("current", "lib")];
    assert_eq!(rules(&circle), [missing(), missing()]);
    let outside = [("lib", "/A.app/Contents/Resources/lib")];
    assert_eq!(rules(&outside), [missing(), missing()]);
}

#[test]
fn libraries_use_the_rpaths_of_the_program() {
    let system = macho::min_version(11);
    let rpath = macho::path(RPATH, "@executable_path/../Frameworks");
    let load = macho::path(LOAD_DYLIB, "@rpath/x.dylib");
    let plugin = macho::library(X86_64, &[system.clone(), load]);
    let mut files = vec![
        ("App/PlugIns/plugin.dylib", plugin),
        (
            "App/Frameworks/x.dylib",
            macho::library(X86_64, std::slice::from_ref(&system)),
        ),
    ];
    let missing = expect(
        "App/PlugIns/plugin.dylib",
        "mac-missing-dylib",
        Severity::Warning,
    );
    // Without a program, something else may have loaded it before.
    assert!(found(&files).contains(&missing));
    // What a helper finds in macOS says nothing about other libraries.
    let swift = macho::path(RPATH, "/usr/lib/swift");
    let helper = macho::build(X86_64, &[system.clone(), swift]);
    files.push(("App/Helpers/helper", helper));
    assert!(found(&files).contains(&missing));
    files.push(("App/MacOS/app", macho::build(X86_64, &[system, rpath])));
    assert!(!found(&files).contains(&missing));
}

#[test]
fn ignores_the_part_of_a_library_that_no_program_uses() {
    let library = |cpu| {
        let dependency = macho::path(macho::LOAD_DYLIB, "@rpath/libb.dylib");
        let commands = [macho::min_version(11), macho::signature(), dependency];
        (cpu, macho::library(cpu, &commands))
    };
    let program = |cpu| {
        let rpath = macho::path(macho::RPATH, "@executable_path/lib");
        macho::build(cpu, &[macho::min_version(11), macho::signature(), rpath])
    };
    let both = macho::universal(&[library(macho::X86_64), library(macho::ARM64)]);
    let (arm64, _) = library(macho::ARM64);
    let errors = |files: &[File<'_>]| {
        let mut errors = found(files);
        errors.retain(|(_, _, severity)| *severity != Severity::Info);
        errors
    };

    let libraries = || {
        [
            ("lib/liba.dylib", both.clone()),
            ("lib/libb.dylib", both.clone()),
        ]
    };
    let [a, b] = libraries();
    assert_eq!(errors(&[("app", program(arm64)), a, b]), []);
    // Without the program, nobody knows who loads the library and how.
    assert_eq!(errors(&libraries()).len(), 4);
    // A helper inside the app does not load the libraries of the app.
    let app = |helper| {
        let [(_, a), _] = libraries();
        found(&[
            ("My.app/Contents/MacOS/app", program(arm64)),
            ("My.app/Contents/Frameworks/liba.dylib", a),
            (helper, program(macho::X86_64)),
        ])
    };
    let parts = |helper| {
        let missing = |f: &&(_, &str, _)| f.1 == "mac-missing-dylib";
        app(helper).iter().filter(missing).count()
    };
    assert_eq!(
        parts("My.app/Contents/Frameworks/Update.framework/update"),
        1
    );
    assert_eq!(parts("My.app/Contents/MacOS/other"), 2);
    // The part that the program uses still counts.
    let [a, _] = libraries();
    let missing = errors(&[("app", program(arm64)), a]);
    assert_eq!(
        missing,
        [expect(
            "lib/liba.dylib",
            "mac-missing-dylib",
            Severity::Warning
        )]
    );
}

#[test]
fn only_warns_about_plugins_that_lack_a_library() {
    let load = |path| macho::path(macho::LOAD_DYLIB, path);
    let commands = |path| [macho::min_version(11), macho::signature(), load(path)];
    let plugin = macho::library(macho::ARM64, &commands("@loader_path/libgone.dylib"));
    let program = |path| macho::build(macho::ARM64, &commands(path));
    let severity = |program| {
        let found = found(&[("app", program), ("plugin.so", plugin.clone())]);
        let mut found = found.into_iter().filter(|f| f.1 == "mac-missing-dylib");
        found.next().unwrap().2
    };
    let system = "/usr/lib/libSystem.B.dylib";
    assert_eq!(severity(program(system)), Severity::Warning);
    // The program does not start without it.
    let linked = program("@executable_path/plugin.so");
    assert_eq!(severity(linked), Severity::Error);
}

#[test]
fn notices_binaries_for_a_newer_macos_than_the_rest() {
    let library =
        |version, sdk| macho::library(ARM64, &[macho::versions(version, sdk), macho::signature()]);
    let severity = |files: &[File<'_>], path: &str| {
        let all = found(files);
        let one = all.iter().find(|finding| finding.0 == path).unwrap();
        assert_eq!(one.1, "mac-min-version");
        one.2
    };

    // Next to a library in another package that works on older systems.
    let old = ("c.tar.gz", tar_gz(&[("x.dylib", library(11, 27))]));
    let new = ("php.tgz", tar_gz(&[("x.so", library(26, 27))]));
    let both = [old, new.clone()];
    assert_eq!(severity(&both, "c.tar.gz/x.dylib"), Severity::Info);
    assert_eq!(severity(&both, "php.tgz/x.so"), Severity::Warning);
    assert_eq!(severity(&[new], "php.tgz/x.so"), Severity::Info);

    // Alone, but nobody seems to have chosen the version.
    assert_eq!(
        severity(&[("x.so", library(26, 26))], "x.so"),
        Severity::Warning
    );
    assert_eq!(
        severity(&[("x.so", library(11, 11))], "x.so"),
        Severity::Info
    );

    // The program decides about its own libraries.
    let program =
        |version| macho::build(ARM64, &[macho::versions(version, 27), macho::signature()]);
    let app = |version| {
        [
            ("app", program(version)),
            ("lib/a.dylib", library(11, 27)),
            ("lib/b.dylib", library(13, 27)),
        ]
    };
    assert_eq!(severity(&app(13), "lib/b.dylib"), Severity::Info);
    assert_eq!(severity(&app(12), "lib/b.dylib"), Severity::Warning);

    // Installers go by the name.
    let wheel = |name| [(name, zip(&[("x.dylib", library(12, 27))]))];
    for (name, expected) in [
        ("x-1-py3-none-macosx_11_0_arm64.whl", Severity::Warning),
        (
            "x-1-py3-none-macosx_10_13_universal2.whl",
            Severity::Warning,
        ),
        ("x-1-py3-none-macosx_12_0_arm64.whl", Severity::Info),
        (
            "x-1-py3-none-macosx_10_13_x86_64.macosx_12_0_arm64.whl",
            Severity::Info,
        ),
    ] {
        assert_eq!(severity(&wheel(name), &format!("{name}/x.dylib")), expected);
    }
}

#[test]
fn tells_where_a_library_is() {
    let with = |dependency| {
        let dependency = macho::path(macho::LOAD_DYLIB, dependency);
        let commands = [macho::min_version(11), macho::signature(), dependency];
        macho::build(macho::ARM64, &commands)
    };
    let library = macho::library(macho::ARM64, &[macho::min_version(11), macho::signature()]);
    let fix = |dependency, place| {
        let dir = directory(&[
            ("My.app/Contents/MacOS/tools/helper", with(dependency)),
            (place, library.clone()),
        ]);
        let checked = check_all(dir.path(), &Options::default());
        let findings = checked
            .reports
            .into_iter()
            .flat_map(|report| report.findings);
        let mut fixes = findings.filter_map(|finding| Some(finding.fix?.line));
        fixes.next()
    };
    let a = "My.app/Contents/Frameworks/liba.dylib";
    for old in [
        "/opt/local/lib/liba.dylib",
        "@executable_path/../Frameworks/liba.dylib",
    ] {
        let new = "@loader_path/../../Frameworks/liba.dylib";
        let line = format!("install_name_tool -change {old} {new} FILE");
        assert_eq!(fix(old, a), Some(line));
    }
    assert_eq!(fix("/opt/local/lib/libb.dylib", a), None);
    let line = "install_name_tool -change /opt/liba.dylib @loader_path/liba.dylib FILE";
    let same = fix("/opt/liba.dylib", "My.app/Contents/MacOS/tools/liba.dylib");
    assert_eq!(same.as_deref(), Some(line));
}

#[test]
fn only_warns_about_spare_copies_of_dylibs() {
    let load = |path| macho::path(macho::LOAD_DYLIB, path);
    let commands =
        |more: &[Vec<u8>]| [&[macho::min_version(11), macho::signature()], more].concat();
    let library = |own, needs| {
        let commands = commands(&[macho::path(macho::ID_DYLIB, own), load(needs)]);
        macho::library(macho::ARM64, &commands)
    };
    let good = library("@rpath/liba.1.dylib", "/usr/lib/libSystem.B.dylib");
    let bad = library("@rpath/liba.1.dylib", "/opt/local/lib/libomp.dylib");
    let plugin = library("plugin.dylib", "/opt/local/lib/libomp.dylib");
    let tool = macho::build(
        macho::ARM64,
        &commands(&[load("@executable_path/liba.1.dylib")]),
    );
    let found = |files: &[File<'_>]| {
        let files = [&[("tool", tool.clone())], files].concat();
        let dir = directory(&files);
        let mut all = findings(dir.path(), &check_all(dir.path(), &Options::default()));
        all.retain(|(_, rule, _)| *rule == "mac-foreign-dylib");
        all.into_iter()
            .map(|(path, _, severity)| (path, severity))
            .collect::<Vec<_>>()
    };
    let error = |path: &str| (path.to_owned(), Severity::Error);
    let warning = |path: &str| (path.to_owned(), Severity::Warning);

    let copies = [("liba.1.dylib", good.clone()), ("liba.dylib", bad.clone())];
    assert_eq!(found(&copies), [warning("liba.dylib")]);
    // The one that counts is never spared.
    let copies = [("liba.1.dylib", bad.clone()), ("liba.dylib", bad.clone())];
    assert_eq!(
        found(&copies),
        [error("liba.1.dylib"), warning("liba.dylib")]
    );
    // Neither are those that may be meant, or that a program loads later.
    assert_eq!(found(&[("liba.dylib", bad.clone())]), [error("liba.dylib")]);
    let elsewhere = [("other/liba.1.dylib", good), ("liba.dylib", bad)];
    assert_eq!(found(&elsewhere), [error("liba.dylib")]);
    assert_eq!(found(&[("plugin.dylib", plugin)]), [error("plugin.dylib")]);
}

#[test]
fn compares_programs_with_the_dylibs_of_the_package() {
    let with = |dylibs: &[(u32, &str)]| {
        let mut commands = vec![macho::min_version(11), macho::signature()];
        let paths = dylibs.iter().map(|(id, path)| macho::path(*id, path));
        commands.extend(paths);
        commands
    };
    let uses = |dylib: &str, needs| {
        let dylibs = [
            (macho::LOAD_DYLIB, "/usr/lib/libSystem.B.dylib"),
            (macho::LOAD_DYLIB, dylib),
        ];
        let program = macho::build(macho::ARM64, &with(&dylibs));
        macho::with_symbols(program, needs, &[])
    };
    let library = |dylibs: &[(u32, &str)], exports| {
        let library = macho::library(macho::ARM64, &with(dylibs));
        macho::with_symbols(library, &[], exports)
    };
    let error = || expect("app", "mac-missing-symbol", Severity::Error);
    let problems = |files: &[File<'_>]| {
        let mut found = found(files);
        found.retain(|(_, _, severity)| *severity != Severity::Info);
        found
    };

    let a = "@loader_path/liba.dylib";
    let app = || ("app", uses(a, &[(1, "_printf"), (2, "_one"), (2, "_two")]));
    let with_a = |exports| problems(&[app(), ("liba.dylib", library(&[], exports))]);
    assert_eq!(with_a(&["_one", "_two", "_three"]), []);
    assert_eq!(with_a(&["_one"]), [error()]);

    // Some libraries only collect what others have.
    let collection = |exports| {
        let b = [(macho::REEXPORT_DYLIB, "@loader_path/libb.dylib")];
        problems(&[
            app(),
            ("liba.dylib", library(&b, &["_one"])),
            ("libb.dylib", library(&[], exports)),
        ])
    };
    assert_eq!(collection(&["_two"]), []);
    assert_eq!(collection(&[]), [error()]);
    let system = [(macho::REEXPORT_DYLIB, "/usr/lib/libc++.1.dylib")];
    assert_eq!(
        problems(&[app(), ("liba.dylib", library(&system, &[]))]),
        []
    );
}

#[test]
fn says_when_it_cannot_compare_functions() {
    let is_told = |name, data: &[u8]| {
        let dir = directory(&[(name, data.to_vec())]);
        let checked = check_all(&dir.path().join(name), &Options::default());
        checked.reports[0].not_checked.contains(&Gap::Names)
    };
    // Replaces the four bytes that say where the name `_one` is.
    let damaged = |file: &[u8], place: u32| {
        let mut file = file.to_vec();
        let at = memchr::memmem::rfind(&file, &place.to_le_bytes()).unwrap();
        file[at..at + 4].fill(0xff);
        file
    };
    let good = pe::export(pe::library(&[]), &["_one"]);
    let name = 0x1000 + (good.len() - "_one\0".len() - 0x400) as u32;
    assert!(!is_told("a.dll", &good));
    assert!(is_told("a.dll", &damaged(&good, name)));

    let path = macho::path(macho::LOAD_DYLIB, "@rpath/liba.dylib");
    let library = macho::library(macho::ARM64, &[macho::min_version(11), path]);
    let good = macho::with_symbols(library, &[(1, "_one")], &["_two"]);
    assert!(!is_told("b.dylib", &good));
    let symbol = [1, 0, 0, 0, 1, 0, 0, 1];
    let at = memchr::memmem::find(&good, &symbol).unwrap();
    let mut bad = good.clone();
    bad[at..at + 4].fill(0xff);
    assert!(is_told("b.dylib", &bad));
    // The list of its own functions is at the end.
    assert!(is_told("b.dylib", &good[..good.len() - 3]));
}

#[test]
fn misses_the_plugin_that_qt_needs() {
    let app_with_library = || {
        let mut library = pe::build(&[("Qt6Widgets.dll", &["??0QApplication@@Q"])], (6, 0));
        library[0x57] = 0x20;
        let qt = pe::export(pe::library(&[]), &["??0QApplication@@Q"]);
        [("main.dll", library), ("Qt6Widgets.dll", qt)]
    };
    for constructor in [
        "??0QApplication@@QEAA@AEAHPEAPEADH@Z",
        "_ZN15QGuiApplicationC1ERiPPci",
    ] {
        let program = || pe::build(&[("Qt6Widgets.dll", &[constructor])], (6, 0));
        let qt = || pe::export(pe::library(&[]), &[constructor]);
        let error = expect("app.exe", "win-missing-qt-plugin", Severity::Error);
        let app = || [("app.exe", program()), ("Qt6Widgets.dll", qt())];
        assert_eq!(found(&app()), [error]);
        let [exe, dll] = app();
        let plugin = ("platforms/qwindows.dll", pe::library(&[]));
        assert_eq!(found(&[exe, dll, plugin]), []);
    }
    // A launcher with everything in a library, and a library of Qt itself.
    let [_, qt] = app_with_library();
    for (name, errors) in [("main.dll", 1), ("Qt6QuickTest.dll", 0)] {
        let [library, _] = app_with_library();
        let files = [(name, library.1), ("Qt6Widgets.dll", qt.1.clone())];
        assert_eq!(found(&files).len(), errors);
    }
    // Qt comes from somewhere else, and so may the plugin.
    let program = pe::build(&[("Qt6Widgets.dll", &["??0QApplication@@Q"])], (6, 0));
    let unknown = expect("app.exe", "win-unknown-dll", Severity::Warning);
    assert_eq!(found(&[("app.exe", program)]), [unknown]);

    let constructor = "__ZN12QApplicationC1ERiPPci";
    let widgets = "@loader_path/../Frameworks/QtWidgets";
    let start = |more: &[Vec<u8>]| [&[macho::min_version(11), macho::signature()], more].concat();
    let program = macho::build(
        macho::ARM64,
        &start(&[macho::path(macho::LOAD_DYLIB, widgets)]),
    );
    let library = || macho::library(macho::ARM64, &start(&[]));
    let app = || {
        let program = macho::with_symbols(program.clone(), &[(1, constructor)], &[]);
        let qt = macho::with_symbols(library(), &[], &[constructor]);
        [
            ("A.app/Contents/MacOS/a", program),
            ("A.app/Contents/Frameworks/QtWidgets", qt),
        ]
    };
    let rules = |files: &[File<'_>]| {
        let mut found = found(files);
        found.retain(|(_, _, severity)| *severity != Severity::Info);
        found
    };
    let error = expect(
        "A.app/Contents/MacOS/a",
        "mac-missing-qt-plugin",
        Severity::Error,
    );
    assert_eq!(rules(&app()), [error]);
    let [exe, dylib] = app();
    let plugin = (
        "A.app/Contents/PlugIns/platforms/libqcocoa.dylib",
        library(),
    );
    assert_eq!(rules(&[exe, dylib, plugin]), []);
}

#[test]
fn tells_what_a_file_needs_without_a_problem() {
    let needs = |files: &[File<'_>], path: &str| {
        let dir = directory(files);
        let checked = check_all(dir.path(), &Options::default());
        let mut reports = checked.reports.into_iter();
        let report = reports.find(|r| r.path == dir.path().join(path)).unwrap();
        let errors = report
            .findings
            .iter()
            .filter(|f| f.severity < Severity::Info);
        assert_eq!(errors.count(), 0);
        report.needs
    };
    let version = |major, minor| Some(Version::new(major, minor, 0));
    let names = |names: &[&str]| names.iter().map(|&name| name.to_owned()).collect();

    // The function is newer than what the header says.
    let program = pe::build(
        &[
            ("own.dll", &[]),
            ("KERNEL32.dll", &["GetSystemTimePreciseAsFileTime"]),
        ],
        (6, 0),
    );
    let files = [("app.exe", program), ("own.dll", pe::library(&[]))];
    let windows = Needs {
        windows: version(8, 0),
        libraries: names(&["kernel32.dll"]),
        ..Needs::default()
    };
    assert_eq!(needs(&files, "app.exe"), [windows]);

    let program = elf::File {
        runpath: "$ORIGIN",
        needed: &["libown.so", "libstdc++.so.6", "libc.so.6"],
        wanted: &[
            ("libc.so.6", "GLIBC_2.4"),
            ("libc.so.6", "GLIBC_2.27"),
            ("libstdc++.so.6", "GLIBCXX_3.4.22"),
        ],
        ..elf::File::default()
    };
    let library = elf::File {
        soname: "libown.so",
        ..elf::File::default()
    };
    let files = [("app", program.build()), ("libown.so", library.build())];
    let linux = Needs {
        glibc: version(2, 27),
        gcc: Some(6),
        libraries: names(&["libc.so.6", "libstdc++.so.6"]),
        ..Needs::default()
    };
    assert_eq!(needs(&files, "app"), [linux]);

    let part = |cpu, minimum| {
        let commands = [
            macho::min_version(minimum),
            macho::signature(),
            macho::path(LOAD_DYLIB, "/usr/lib/libSystem.B.dylib"),
            macho::path(LOAD_DYLIB, "@loader_path/own.dylib"),
            macho::path(LOAD_DYLIB, "@rpath/libswiftCore.dylib"),
            macho::path(RPATH, "/usr/lib/swift"),
            macho::path(LOAD_DYLIB, "@rpath/link.dylib"),
            macho::path(RPATH, "@loader_path"),
        ];
        (cpu, macho::build(cpu, &commands))
    };
    let own = |cpu| {
        let commands = [macho::min_version(11), macho::signature()];
        (cpu, macho::library(cpu, &commands))
    };
    let files = [
        (
            "app",
            macho::universal(&[part(X86_64, 12), part(ARM64, 13)]),
        ),
        ("own.dylib", macho::universal(&[own(X86_64), own(ARM64)])),
        // Links have a name that the library does not know.
        ("link.dylib", vec![]),
    ];
    let macos = |arch: &str, major| Needs {
        arch: Some(arch.to_owned()),
        macos: version(major, 0),
        libraries: names(&["/usr/lib/libSystem.B.dylib", "@rpath/libswiftCore.dylib"]),
        ..Needs::default()
    };
    assert_eq!(
        needs(&files, "app"),
        [macos("x86_64", 12), macos("arm64", 13)]
    );
}

#[test]
fn leaves_out_windows_files_in_macos_apps() {
    let program = pe::build(&[("VCRUNTIME140.dll", &[])], (6, 0));
    let dir = directory(&[
        (
            "My.app/Contents/Resources/setuptools/cli.exe",
            program.clone(),
        ),
        ("other/cli.exe", program),
    ]);
    let checked = check_all(dir.path(), &Options::default());
    assert_eq!(
        findings(dir.path(), &checked),
        [expect("other/cli.exe", "win-vc-runtime", Severity::Error)]
    );
    assert_eq!(checked.reports[0].not_checked, [Gap::WindowsFilesInApp]);
    assert_eq!(checked.reports[0].needs, []);
}

#[test]
fn leaves_out_launchers_that_python_brings_along() {
    let program = pe::build(&[("VCRUNTIME140.dll", &[])], (6, 0));
    let error = |path| expect(path, "win-vc-runtime", Severity::Error);
    let bundled = "ensurepip/_bundled/setuptools-79.0.1-py3-none-any.whl/setuptools/gui.exe";
    let dir = directory(&[
        (bundled, program.clone()),
        ("site-packages/setuptools/cli-64.exe", program.clone()),
        ("site-packages/setuptools/other.exe", program.clone()),
        ("site-packages/tool/cli.exe", program.clone()),
        // Whoever makes setuptools wants to know.
        ("setuptools/cli-64.exe", program),
    ]);
    let checked = check_all(dir.path(), &Options::default());
    let expected = [
        error("setuptools/cli-64.exe"),
        error("site-packages/setuptools/other.exe"),
        error("site-packages/tool/cli.exe"),
    ];
    assert_eq!(findings(dir.path(), &checked), expected);
    let left_out = (checked.reports.iter())
        .filter(|report| report.not_checked == [Gap::SetuptoolsLaunchers])
        .count();
    assert_eq!(left_out, 2);
}

#[test]
fn admits_what_only_the_whole_installation_can_tell() {
    let library = |name, rpath| {
        let commands = [
            macho::min_version(11),
            macho::signature(),
            macho::path(LOAD_DYLIB, name),
            macho::path(RPATH, rpath),
        ];
        macho::library(ARM64, &commands)
    };
    let named = |name| {
        let id = macho::path(ID_DYLIB, name);
        macho::library(ARM64, &[macho::min_version(11), macho::signature(), id])
    };
    let files = [
        // Python loads it before, and macOS then goes by the name.
        ("a/core.so", named("@rpath/core.so")),
        // Java libraries often have another file name than their own name.
        ("a/libz.dylib", named("@rpath/libz.0.dylib")),
        ("a/j.dylib", library("@rpath/libz.0.dylib", "@loader_path/")),
        (
            "a/more.so",
            library("@rpath/core.so", "@loader_path/../lib"),
        ),
        (
            "a/typo.so",
            library("@rpath/c0re.so", "@loader_path/../lib"),
        ),
        // npm installs packages side by side.
        (
            "b.tgz",
            tar_gz(&[(
                "package/lib/x.node",
                library("@rpath/y.dylib", "@loader_path/../../../y/lib"),
            )]),
        ),
    ];
    let mut all = found(&files);
    all.retain(|(_, rule, _)| *rule == "mac-missing-dylib");
    assert_eq!(
        all,
        [
            expect("a/j.dylib", "mac-missing-dylib", Severity::Warning),
            expect("a/more.so", "mac-missing-dylib", Severity::Warning),
            expect("a/typo.so", "mac-missing-dylib", Severity::Warning),
            expect(
                "b.tgz/package/lib/x.node",
                "mac-missing-dylib",
                Severity::Warning
            ),
        ]
    );
}

#[test]
fn looks_into_the_folder_of_pyinstaller() {
    let loader = pe::build(&[("KERNEL32.dll", &["ExitProcess"])], (6, 0));
    let program = pyinstaller(loader, &[(b'o', "pyi-contents-directory x", vec![])]);
    let library = || pe::library(&["VCRUNTIME140.dll"]);
    let missing = |folder: &str| {
        let runtime = format!("{folder}/VCRUNTIME140.dll");
        let mut found = found(&[
            ("app.exe", program.clone()),
            ("x/a/b.pyd", library()),
            (&runtime, pe::library(&[])),
        ]);
        found.retain(|(_, rule, _)| *rule == "win-vc-runtime");
        found.len()
    };
    assert_eq!(missing("x"), 0);
    assert_eq!(missing("y"), 1);
}

#[test]
fn looks_into_programs_of_pyinstaller() {
    let loader = || pe::build(&[("KERNEL32.dll", &["ExitProcess"])], (6, 0));
    let library = || pe::library(&["VCRUNTIME140.dll"]);
    let runtime = || (b'b', "VCRUNTIME140.dll", pe::library(&[]));
    let extension = || (b'b', r"a\b.pyd", library());
    let whole = pyinstaller(loader(), &[(b's', "main", vec![]), extension(), runtime()]);
    // The files inside are only there for this program.
    let files = [("whole.exe", whole), ("other.dll", library())];
    let missing = |path| expect(path, "win-vc-runtime", Severity::Error);
    assert_eq!(found(&files), [missing("other.dll")]);
    let without = || pyinstaller(loader(), &[extension()]);
    assert_eq!(
        found(&[
            ("app.exe", without()),
            ("VCRUNTIME140.dll", pe::library(&[]))
        ]),
        [missing("app.exe/a/b.pyd")]
    );
    let packed = zip(&[("x/app.exe", without())]);
    assert_eq!(
        found(&[("a.zip", packed)]),
        [missing("a.zip/x/app.exe/a/b.pyd")]
    );
    // Data can contain programs and packages, too.
    let inner = zip(&[("c.pyd", library())]);
    let program = pyinstaller(loader(), &[(b'x', "e.zip", inner), (b'x', "d", without())]);
    assert_eq!(
        found(&[("app.exe", program)]),
        [missing("app.exe/e.zip/c.pyd"), missing("app.exe/d/a/b.pyd")]
    );
}

#[test]
fn says_which_programs_of_pyinstaller_stay_closed() {
    let loader = || pe::build(&[("KERNEL32.dll", &["ExitProcess"])], (6, 0));
    let gaps = |program: Vec<u8>| {
        let dir = directory(&[("app.exe", program)]);
        let checked = check_all(&dir.path().join("app.exe"), &Options::default());
        let mut gaps = checked.reports.iter().flat_map(|r| &r.not_checked);
        let is_open = !gaps.any(|gap| *gap == Gap::PyInstaller);
        (is_open, checked.reports.len(), checked.failures.len())
    };
    let library = || (b'b', "a.dll", pe::library(&[]));
    let good = pyinstaller(loader(), &[library()]);
    assert_eq!(gaps(good.clone()), (true, 2, 0));
    // The rest is inside of another program.
    let other = (b'd', "other.exe:b.dll", vec![]);
    assert_eq!(
        gaps(pyinstaller(loader(), &[library(), other])),
        (false, 1, 0)
    );

    let list = good.len() - 88 - 24;
    let mut damaged = good.clone();
    damaged[list + 3] = 9;
    assert_eq!(gaps(damaged), (false, 1, 0));
    let mut damaged = good.clone();
    damaged[list + 8] = 0xff;
    assert_eq!(gaps(damaged), (true, 1, 1));

    let mut deep = good;
    for _ in 0..5 {
        deep = pyinstaller(loader(), &[(b'x', "deep.exe", deep)]);
    }
    assert!(!gaps(deep).0);
}

#[test]
fn programs_of_pyinstaller_keep_the_promises_around_them() {
    let cpu = ARM64;
    let program = |oldest| macho::build(cpu, &[macho::min_version(oldest), macho::signature()]);
    let library = macho::library(cpu, &[macho::min_version(14), macho::signature()]);
    let app = pyinstaller(program(11), &[(b'b', "x.dylib", library)]);
    let plist = b"<key>LSMinimumSystemVersion</key><string>12.0</string>".to_vec();
    let files = [
        ("A.app/Contents/MacOS/a", app),
        ("A.app/Contents/Info.plist", plist),
    ];
    let expected = "A.app/Contents/MacOS/a/x.dylib";
    let too_new = |path: String| (path, "mac-min-version", Severity::Warning);
    let warnings = |files: &[File<'_>]| {
        let mut found = found(files);
        found.retain(|finding| finding.1 == "mac-min-version" && finding.2 < Severity::Info);
        found
    };
    assert_eq!(warnings(&files), [too_new(expected.into())]);
    let archive = [("a.zip", zip(&files))];
    assert_eq!(warnings(&archive), [too_new(format!("a.zip/{expected}"))]);
}

#[test]
fn knows_that_other_wheels_bring_libraries() {
    let extension = macho::library(
        ARM64,
        &[
            macho::min_version(11),
            macho::signature(),
            macho::path(LOAD_DYLIB, "@rpath/libc10.dylib"),
        ],
    );
    let wheel = |requirement: &str| {
        let metadata = format!("Name: a\n{requirement}\nThe description\n");
        zip(&[
            ("a/x.so", extension.clone()),
            ("a-1.dist-info/METADATA", metadata.into_bytes()),
        ])
    };
    let severity = |requirement| {
        let mut found = found(&[("a.whl", wheel(requirement))]);
        found.retain(|(_, rule, _)| *rule == "mac-missing-dylib");
        found.remove(0).2
    };
    // PyTorch has loaded it before.
    assert_eq!(severity("Requires-Dist: torch\n"), Severity::Warning);
    assert_eq!(severity(""), Severity::Error);
}

#[test]
fn compares_an_app_with_what_it_promises() {
    let plist = |version: &str| {
        let text = "<dict>\n<key>LSMinimumSystemVersion</key>\n\t<string>VERSION</string></dict>";
        text.replace("VERSION", version).into_bytes()
    };
    let library = |cpu, version| {
        let commands = [macho::min_version(version), macho::signature()];
        macho::library(cpu, &commands)
    };
    let wrong = |cpu, promised, needed| {
        let files = [
            ("My.app/Contents/Info.plist", plist(promised)),
            ("My.app/Contents/Frameworks/a.dylib", library(cpu, needed)),
            // Not part of the app.
            ("b.dylib", library(cpu, needed)),
        ];
        let promises = |finding: &&Finding| finding.message.contains("promises");
        let in_zip = directory(&[("app.zip", zip(&files))]);
        let count = |path: &Path| {
            let checked = check_all(path, &Options::default());
            let findings = checked.reports.iter().flat_map(|report| &report.findings);
            findings.filter(promises).count()
        };
        let dir = directory(&files);
        assert_eq!(count(&in_zip.path().join("app.zip")), count(dir.path()));
        let mut found = found(&files);
        found.retain(|finding| finding.2 == Severity::Warning && finding.0 != "b.dylib");
        found
    };
    let warning = expect(
        "My.app/Contents/Frameworks/a.dylib",
        "mac-min-version",
        Severity::Warning,
    );
    assert_eq!(wrong(macho::X86_64, "12.5", 13), [warning]);
    assert_eq!(wrong(macho::X86_64, "13", 13), []);
    assert_eq!(wrong(macho::X86_64, "$(MACOSX_DEPLOYMENT_TARGET)", 13), []);
    // There is nothing older for Apple silicon.
    assert_eq!(wrong(macho::ARM64, "10.15", 11), []);
}

#[test]
fn is_only_certain_about_the_main_program_of_an_app() {
    let commands = [macho::min_version(14), macho::signature()];
    let program = macho::build(ARM64, &commands);
    let found = |plist: &str, oldest: Option<&str>| {
        let plist = format!("<key>LSMinimumSystemVersion</key><string>12.0</string>{plist}");
        let dir = directory(&[
            ("My App.app/Contents/Info.plist", plist.into_bytes()),
            ("My App.app/Contents/MacOS/My App", program.clone()),
            ("My App.app/Contents/MacOS/helper", program.clone()),
            (
                "My App.app/Contents/Frameworks/a.dylib",
                macho::library(ARM64, &commands),
            ),
        ]);
        let options = Options {
            min_macos: oldest.map(|version| version.parse().unwrap()),
            ..Options::default()
        };
        let mut found = findings(dir.path(), &check_all(dir.path(), &options));
        found.retain(|(_, rule, _)| *rule == "mac-min-version");
        found.sort();
        let names = found.into_iter().map(|(path, _, severity)| {
            let name = path.rsplit('/').next().unwrap().to_owned();
            (name, severity)
        });
        names.collect::<Vec<_>>()
    };
    let expect = |library, main, helper| {
        [("a.dylib", library), ("My App", main), ("helper", helper)]
            .map(|(name, severity)| (name.to_owned(), severity))
    };
    let (error, warning) = (Severity::Error, Severity::Warning);
    // Without a name in the file, it is that of the app.
    assert_eq!(found("", None), expect(warning, error, warning));
    let other = "<key>CFBundleExecutable</key>\n<string>helper</string>";
    assert_eq!(found(other, None), expect(warning, warning, error));
    // Somebody has asked for this version.
    assert_eq!(found("", Some("13.0")), expect(error, error, error));
}

#[test]
fn skips_static_libraries_for_several_processors() {
    let library = || b"!<arch>\n#1/20           ".to_vec();
    let program = macho::build(ARM64, &[]);
    let check = |parts: &[(u32, Vec<u8>)]| {
        let dir = directory(&[
            ("tool.exe", pe::build(&[], (6, 0))),
            ("lib/libtool.a", macho::universal(parts)),
        ]);
        let checked = check_all(dir.path(), &Options::default());
        assert_eq!(checked.reports.len(), 1);
        checked.failures.len()
    };
    assert_eq!(check(&[(X86_64, library()), (ARM64, library())]), 0);
    // This is no library, and macOS may start the other part.
    assert_eq!(check(&[(X86_64, library()), (ARM64, program)]), 1);
}

#[test]
fn reports_what_it_cannot_read_and_goes_on() {
    let mut cut = zip(&[("x.dll", pe::library(&["VCRUNTIME140.dll"]))]);
    cut.truncate(cut.len() / 2);
    let dir = directory(&[
        ("cut.zip", cut),
        (
            "good.zip",
            zip(&[("x.dll", pe::library(&["VCRUNTIME140.dll"]))]),
        ),
        ("no.gem", tar(&[("metadata.gz", vec![])])),
        ("notes.txt", b"MZ is how programs start".to_vec()),
        ("part.o", macho::object(ARM64, &[macho::min_version(11)])),
        ("python.whl", zip(&[("x.py", vec![])])),
    ]);
    let checked = check_all(dir.path(), &Options::default());
    let missing = expect("good.zip/x.dll", "win-vc-runtime", Severity::Error);
    assert_eq!(findings(dir.path(), &checked), [missing]);
    let failed: Vec<_> = checked
        .failures
        .iter()
        .map(|(path, e)| (path.strip_prefix(dir.path()).unwrap(), e))
        .collect();
    assert!(
        matches!(
            failed[..],
            [(a, Error::Malformed(_)), (b, Error::Malformed(_))]
                if a == Path::new("cut.zip") && b == Path::new("no.gem")
        ),
        "{failed:?}"
    );

    // A file that was asked for by name has to be a binary.
    let checked = check_all(&dir.path().join("notes.txt"), &Options::default());
    assert!(matches!(checked.failures[..], [(_, Error::Unsupported)]));
}
