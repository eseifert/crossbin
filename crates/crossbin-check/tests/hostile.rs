// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Checks small files that would need endless time or memory, because many entries lead
//! to the same place.

mod binaries;

use std::fs;

use binaries::{
    elf,
    macho::{self, LOAD_DYLIB, X86_64},
    pe,
};
use crossbin_check::{Error, Gap, Options, Report, check};

fn try_check(data: &[u8]) -> Result<Report, Error> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("file");
    fs::write(&path, data).unwrap();
    check(&path, &Options::default())
}

fn is_damaged(data: &[u8], message: &str) -> bool {
    matches!(try_check(data), Err(Error::Malformed(text)) if text.contains(message))
}

#[test]
fn universal_file_with_one_part_many_times() {
    let mut part = macho::library(X86_64, &[macho::min_version(11)]);
    part.resize(1000, 0);
    let mut file = macho::universal(&[(X86_64, part)]);
    assert!(try_check(&file).is_ok());
    for number in 1..100 {
        file.copy_within(8..28, 8 + 20 * number);
    }
    file[7] = 100;
    assert!(is_damaged(&file, "overlap"));
}

#[test]
fn macos_library_with_one_list_many_times() {
    let library = macho::path(LOAD_DYLIB, "@loader_path/a.dylib");
    let name = "x".repeat(5000);
    let build = |count: usize| {
        // The commands of `with_symbols` follow those that are there.
        let filler = vec![macho::min_version(11); count];
        let commands = [vec![library.clone()], filler].concat();
        let file = macho::library(X86_64, &commands);
        let end = file.len();
        let mut file = macho::with_symbols(file, &[(1, &name)], &[]);
        let table = file[end..end + 24].to_vec();
        for place in (end - 24 * count..end).step_by(24) {
            file[place..place + 24].copy_from_slice(&table);
        }
        file
    };
    let gaps = |count| try_check(&build(count)).unwrap().not_checked;
    assert!(!gaps(1).contains(&Gap::Names));
    assert!(gaps(100).contains(&Gap::Names));
}

#[test]
fn windows_libraries_with_one_list_for_all() {
    let functions: Vec<_> = (0..1000).map(|number| format!("f{number}")).collect();
    let functions: Vec<_> = functions.iter().map(String::as_str).collect();
    let mut imports = vec![("a.dll", &functions[..])];
    imports.resize(100, ("b.dll", &["f"]));
    let mut file = pe::build(&imports, (6, 0));
    assert!(try_check(&file).is_ok());
    let list = file[0x400..0x404].to_vec();
    for number in 1..100 {
        file[0x400 + 20 * number..][..4].copy_from_slice(&list);
    }
    assert!(is_damaged(&file, "too many names"));
}

#[test]
fn linux_library_with_one_version_many_times() {
    let library = "l".repeat(10_000);
    let file = elf::File {
        wanted: &[(&library, "V_1")],
        ..elf::File::default()
    };
    let mut file = file.build();
    assert!(try_check(&file).is_ok());
    // One version, which follows behind these 16 bytes, and nothing after it.
    let is_list =
        |bytes: &[u8]| bytes.starts_with(&[1, 0, 1, 0]) && bytes[8..] == [16, 0, 0, 0, 0, 0, 0, 0];
    let place = file.windows(16).position(is_list).unwrap();
    file[place + 2..place + 4].fill(0xff);
    assert!(is_damaged(&file, "too many names"));
}
