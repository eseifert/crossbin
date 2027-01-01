// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Which program needs a library.

mod binaries;

use std::{collections::BTreeMap, fs, path::Path};

use binaries::{elf, macho, pe};
use crossbin_check::{Options, Role, check_all};

/// The role of each file, by its path.
fn roles(files: &[(&str, Vec<u8>)]) -> BTreeMap<String, Role> {
    let dir = tempfile::tempdir().unwrap();
    for (name, data) in files {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, data).unwrap();
    }
    let inside = |path: &Path| {
        let path = path.strip_prefix(dir.path()).unwrap();
        path.to_str().unwrap().replace('\\', "/")
    };
    let checked = check_all(dir.path(), &Options::default());
    let roles = checked.reports.into_iter().map(|report| {
        let role = match report.role {
            Role::Linked {
                programs,
                more,
                through,
            } => Role::Linked {
                programs: programs.iter().map(|path| inside(path).into()).collect(),
                more,
                through: through.map(|path| inside(&path).into()),
            },
            other => other,
        };
        (inside(&report.path), role)
    });
    roles.collect()
}

fn linked(programs: &[&str], through: Option<&str>) -> Role {
    Role::Linked {
        programs: programs.iter().map(Into::into).collect(),
        more: false,
        through: through.map(Into::into),
    }
}

fn linux(interpreter: &str, needed: &[&str]) -> Vec<u8> {
    let file = elf::File {
        interpreter,
        needed,
        runpath: "$ORIGIN",
        ..elf::File::default()
    };
    file.build()
}

const LOADER: &str = "/lib64/ld-linux-x86-64.so.2";

#[test]
fn follows_libraries_up_to_the_programs() {
    let found = roles(&[
        ("a-tool", linux(LOADER, &["libb.so"])),
        ("main", linux(LOADER, &["liba.so"])),
        ("liba.so", linux("", &["libb.so"])),
        // These two need each other.
        ("libb.so", linux("", &["libc1.so"])),
        ("libc1.so", linux("", &["libb.so"])),
        ("plugin.so", linux("", &["liba.so", "libd.so"])),
        ("libd.so", linux("", &[])),
    ]);
    assert_eq!(found["main"], Role::Program);
    assert_eq!(found["liba.so"], linked(&["main"], None));
    assert_eq!(found["libb.so"], linked(&["a-tool", "main"], None));
    let through = Some("libb.so");
    assert_eq!(found["libc1.so"], linked(&["a-tool", "main"], through));
    assert_eq!(found["plugin.so"], Role::Unlinked);
    assert_eq!(found["libd.so"], Role::Unlinked);
}

#[test]
fn follows_libraries_of_windows_and_macos() {
    let load = |id, path| macho::path(id, path);
    let mac = |commands: &[Vec<u8>]| macho::build(macho::ARM64, commands);
    let library = || macho::library(macho::ARM64, &[macho::min_version(11)]);
    let found = roles(&[
        ("win/tool.exe", pe::build(&[("a.dll", &[])], (6, 0))),
        ("win/A.dll", pe::library(&["b.dll"])),
        ("win/b.dll", pe::library(&[])),
        ("win/plugin.dll", pe::library(&["b.dll"])),
        // Another directory, where the program does not look.
        ("win/other/a.dll", pe::library(&[])),
        (
            "mac/tool",
            mac(&[
                macho::min_version(11),
                load(macho::LOAD_DYLIB, "@executable_path/a.dylib"),
                load(macho::LOAD_WEAK_DYLIB, "@executable_path/weak.dylib"),
            ]),
        ),
        ("mac/a.dylib", library()),
        ("mac/weak.dylib", library()),
        ("linux/module.so", linux("", &[])),
    ]);
    assert_eq!(found["win/A.dll"], linked(&["win/tool.exe"], None));
    let through = Some("win/A.dll");
    assert_eq!(found["win/b.dll"], linked(&["win/tool.exe"], through));
    assert_eq!(found["win/plugin.dll"], Role::Unlinked);
    assert_eq!(found["win/other/a.dll"], Role::Unlinked);
    assert_eq!(found["mac/a.dylib"], linked(&["mac/tool"], None));
    // The program starts without it.
    assert_eq!(found["mac/weak.dylib"], Role::Unlinked);
    // There is no program for Linux that could link it.
    assert_eq!(found["linux/module.so"], Role::Library);
}

#[test]
fn goes_by_the_name_of_the_file_on_macos() {
    let named = |id| {
        let commands = [macho::min_version(11), macho::path(macho::ID_DYLIB, id)];
        macho::library(macho::ARM64, &commands)
    };
    let loads = |path| {
        let commands = [macho::min_version(11), macho::path(macho::LOAD_DYLIB, path)];
        macho::build(macho::ARM64, &commands)
    };
    let found = roles(&[
        ("copies/tool", loads("@executable_path/liba.1.dylib")),
        ("copies/liba.1.dylib", named("@rpath/liba.1.dylib")),
        ("copies/liba.dylib", named("@rpath/liba.1.dylib")),
    ]);
    let tool = linked(&["copies/tool"], None);
    assert_eq!(found["copies/liba.1.dylib"], tool);
    assert_eq!(found["copies/liba.dylib"], Role::Unlinked);

    // Nothing else can be meant.
    let found = roles(&[
        ("renamed/tool", loads("@executable_path/liba.1.dylib")),
        ("renamed/liba.dylib", named("@rpath/liba.1.dylib")),
    ]);
    assert_eq!(found["renamed/liba.dylib"], linked(&["renamed/tool"], None));
}

#[test]
fn admits_that_it_does_not_name_all_programs() {
    let names: Vec<String> = (0..101).map(|number| format!("tool{number:03}")).collect();
    let mut files: Vec<_> = (names.iter())
        .map(|name| (&**name, linux(LOADER, &["liba.so"])))
        .collect();
    files.push(("liba.so", linux("", &[])));
    let Role::Linked { programs, more, .. } = &roles(&files)["liba.so"] else {
        panic!();
    };
    assert_eq!((programs.len(), *more), (100, true));
    let Role::Linked { programs, more, .. } = &roles(&files[1..])["liba.so"] else {
        panic!();
    };
    assert_eq!((programs.len(), *more), (100, false));
}
