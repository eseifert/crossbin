// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Builds installers like those of NSIS, with just the commands that unpack files.

use std::io::Write;

use flate2::{Compression, write::DeflateEncoder};
use lzma_rust2::{LzmaOptions, LzmaWriter};

#[derive(Clone, Copy, PartialEq)]
pub enum Packing {
    None,
    Deflate,
    Lzma,
    /// All files together.
    WholeDeflate,
    WholeLzma,
}

pub enum Command<'a> {
    SetDirectory(&'a str),
    /// The variable that commands for directories use, with its new value.
    KeepDirectory(&'a str),
    Extract(&'a str, Vec<u8>),
}

#[derive(Clone, Copy, PartialEq)]
pub enum Version {
    Two,
    Three,
    ThreeUnicode,
    /// The first one with Unicode.
    Park,
    /// For 64 bits.
    Large,
}

const VARIABLES: [(&str, u16); 4] = [
    ("$INSTDIR", 21),
    ("$OUTDIR", 22),
    ("$PLUGINSDIR", 26),
    ("$_OUTDIR", 31),
];

fn encode(text: &str, version: Version) -> Vec<u8> {
    let mut letters: Vec<u16> = Vec::new();
    let mut rest = text;
    while let Some(next) = rest.chars().next() {
        let variable = VARIABLES.iter().find(|(name, _)| rest.starts_with(name));
        if let Some((name, number)) = variable {
            letters.extend(match version {
                Version::Two => vec![0xfd, 0x80 | number, 0x80],
                Version::Three => vec![3, 0x80 | number, 0x80],
                Version::ThreeUnicode | Version::Large => vec![3, 0x8080 | number],
                Version::Park => vec![0xe001, 0x8000 | number],
            });
            rest = &rest[name.len()..];
        } else if let Some(after) = rest.strip_prefix("$SYSDIR") {
            letters.extend(match version {
                Version::Two => vec![0xfe, 0x25, 0x29],
                Version::Three => vec![2, 0x25, 0x29],
                Version::ThreeUnicode | Version::Large => vec![2, 0x2925],
                Version::Park => vec![0xe002, 0x2925],
            });
            rest = after;
        } else {
            letters.push(next as u16);
            rest = &rest[1..];
        }
    }
    letters.push(0);
    match version {
        Version::Two | Version::Three => letters.iter().map(|letter| *letter as u8).collect(),
        _ => letters
            .iter()
            .flat_map(|letter| letter.to_le_bytes())
            .collect(),
    }
}

fn pack(data: &[u8], packing: Packing) -> Vec<u8> {
    match packing {
        Packing::None => data.to_vec(),
        Packing::Deflate | Packing::WholeDeflate => {
            let mut writer = DeflateEncoder::new(Vec::new(), Compression::fast());
            writer.write_all(data).unwrap();
            writer.finish().unwrap()
        }
        Packing::Lzma | Packing::WholeLzma => {
            let options = LzmaOptions {
                dict_size: 1 << 16,
                ..LzmaOptions::default()
            };
            let mut writer = LzmaWriter::new_no_header(Vec::new(), &options, true).unwrap();
            writer.write_all(data).unwrap();
            let packed = writer.finish().unwrap();
            [&[0x5d, 0, 0, 1, 0][..], &packed].concat()
        }
    }
}

/// Appends files to a program as NSIS does.
pub fn nsis(
    mut program: Vec<u8>,
    version: Version,
    packing: Packing,
    commands: &[Command<'_>],
    more_text: &str,
) -> Vec<u8> {
    let whole = matches!(packing, Packing::WholeDeflate | Packing::WholeLzma);
    let part = |data: &[u8]| {
        let (size, data) = match packing {
            Packing::Deflate | Packing::Lzma => {
                let packed = pack(data, packing);
                (packed.len() as u32 | 1 << 31, packed)
            }
            _ => (data.len() as u32, data.to_vec()),
        };
        [&size.to_le_bytes()[..], &data].concat()
    };
    let letter = encode("", version).len();
    let mut texts = encode("", version);
    let mut add = |text: &str| {
        let at = texts.len() / letter;
        texts.extend(encode(text, version));
        at as u32
    };
    let mut list = Vec::new();
    let mut files = Vec::new();
    for command in commands {
        let values = match command {
            Command::SetDirectory(path) => [11, add(path), 1, 0, 0, 0, 0],
            Command::KeepDirectory(path) => [25, 31, add(path), 0, 0, 0, 0],
            Command::Extract(path, data) => {
                let at = files.len() as u32;
                files.extend(part(data));
                [20, 0, add(path), at, 0, 0, 0]
            }
        };
        list.extend(values.iter().flat_map(|value| value.to_le_bytes()));
    }
    add(more_text);

    let padding = if version == Version::Large { 4 } else { 0 };
    let start = 4 + 8 * (8 + padding);
    let places = [
        (start, 0),
        (start, 0),
        (start, commands.len()),
        (start + list.len(), 0),
    ];
    let end = (start + list.len() + texts.len(), 0);
    let mut script = vec![0; 4];
    for (at, count) in places.into_iter().chain([end; 4]) {
        script.extend((at as u32).to_le_bytes());
        script.resize(script.len() + padding, 0);
        script.extend((count as u32).to_le_bytes());
    }
    script.extend(list);
    script.extend(texts);

    let mut content = part(&script);
    content.extend(files);
    if whole {
        content = pack(&content, packing);
    }
    program.extend([0; 4]);
    program.extend(b"\xef\xbe\xad\xdeNullsoftInst");
    program.extend((script.len() as u32).to_le_bytes());
    program.extend((28 + content.len() as u32).to_le_bytes());
    program.extend(content);
    program
}
