// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Builds programs like those that PyInstaller makes with `--onefile`.

use std::io::Write;

use flate2::{Compression, write::ZlibEncoder};

/// Appends files to a program as PyInstaller does, each with its kind.
pub fn pyinstaller(mut program: Vec<u8>, files: &[(u8, &str, Vec<u8>)]) -> Vec<u8> {
    let start = program.len();
    let mut list = Vec::new();
    for (kind, name, data) in files {
        let mut zlib = ZlibEncoder::new(Vec::new(), Compression::fast());
        zlib.write_all(data).unwrap();
        let packed = zlib.finish().unwrap();
        let numbers = [
            18 + name.len() + 1,
            program.len() - start,
            packed.len(),
            data.len(),
        ];
        list.extend(numbers.iter().flat_map(|n| (*n as u32).to_be_bytes()));
        list.extend([1, *kind]);
        list.extend(name.bytes().chain([0]));
        program.extend(packed);
    }
    let at = program.len() - start;
    program.extend(&list);
    program.extend(b"MEI\x0c\x0b\x0a\x0b\x0e");
    for number in [at + list.len() + 88, at, list.len(), 313] {
        program.extend((number as u32).to_be_bytes());
    }
    program.extend([0; 64]);
    program
}
