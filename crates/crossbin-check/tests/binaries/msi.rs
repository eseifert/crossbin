// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Builds installers for Windows, with the tables that Crossbin reads.

use std::io::Write;

use flate2::{Compression, write::DeflateEncoder};

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Stored,
    Zip,
    Lzx,
}

pub struct Msi<'a> {
    /// Each with the one above it.
    pub directories: &'a [(&'a str, &'a str, &'a str)],
    /// Directory, name and content.
    pub files: &'a [(&'a str, &'a str, Vec<u8>)],
    /// Under this condition, the installer starts, or says this.
    pub condition: (&'a str, &'a str),
    /// `#` means that it is inside.
    pub cabinet: &'a str,
    pub method: Method,
}

enum Cell<'a> {
    Text(&'a str),
    Number(usize),
}
use Cell::{Number, Text};

/// Names of the columns, with their types: text, and numbers of two and four bytes.
type Columns = &'static [(&'static str, u16)];
const TEXT: u16 = 0x8d48;
const SHORT: u16 = 0x8502;
const LONG: u16 = 0x8104;

const TABLES: [(&str, Columns); 5] = [
    (
        "Directory",
        &[
            ("Directory", TEXT),
            ("Directory_Parent", TEXT),
            ("DefaultDir", TEXT),
        ],
    ),
    (
        "Component",
        &[
            ("Component", TEXT),
            ("ComponentId", TEXT),
            ("Directory_", TEXT),
            ("Attributes", SHORT),
        ],
    ),
    (
        "File",
        &[
            ("File", TEXT),
            ("Component_", TEXT),
            ("FileName", TEXT),
            ("FileSize", LONG),
        ],
    ),
    ("Media", &[("DiskId", SHORT), ("Cabinet", TEXT)]),
    (
        "LaunchCondition",
        &[("Condition", TEXT), ("Description", TEXT)],
    ),
];

impl Msi<'_> {
    pub fn build(&self) -> Vec<u8> {
        let keys: Vec<_> = (0..self.files.len())
            .map(|n| (format!("File{n}"), format!("Component{n}")))
            .collect();
        let files = || self.files.iter().zip(&keys);
        let rows: [Vec<Vec<Cell<'_>>>; 5] = [
            (self.directories.iter())
                .map(|(key, above, name)| vec![Text(key), Text(above), Text(name)])
                .collect(),
            files()
                .map(|((dir, ..), (_, part))| vec![Text(part), Text(""), Text(dir), Number(0)])
                .collect(),
            files()
                .map(|((_, name, data), (key, part))| {
                    vec![Text(key), Text(part), Text(name), Number(data.len())]
                })
                .collect(),
            vec![vec![Number(1), Text(self.cabinet)]],
            vec![vec![Text(self.condition.0), Text(self.condition.1)]],
        ];
        let mut texts = Vec::new();
        let mut columns = Vec::new();
        let mut streams = Vec::new();
        for ((table, kinds), rows) in TABLES.iter().zip(&rows) {
            for (number, (name, kind)) in (1..).zip(*kinds) {
                let kind = usize::from(*kind) - 0x8000;
                columns.push(vec![Text(table), Number(number), Text(name), Number(kind)]);
            }
            let kinds: Vec<_> = kinds.iter().map(|(_, kind)| *kind).collect();
            streams.push((*table, table_data(&kinds, rows, &mut texts)));
        }
        let columns = table_data(&[TEXT, SHORT, TEXT, SHORT], &columns, &mut texts);
        streams.push(("_Columns", columns));
        // The encoding, which does not matter here.
        let mut pool = vec![0; 4];
        for text in &texts {
            pool.extend((text.len() as u16).to_le_bytes());
            pool.extend([1, 0]);
        }
        streams.push(("_StringPool", pool));
        streams.push(("_StringData", texts.concat().into_bytes()));
        let tables = streams.into_iter().map(|(name, data)| {
            let name: Vec<u16> = [0x4840].into_iter().chain(encode(name)).collect();
            (name, data)
        });
        let mut streams: Vec<_> = tables.collect();
        if let Some(name) = self.cabinet.strip_prefix('#') {
            let files = files().map(|((.., data), (key, _))| (key.as_str(), data.as_slice()));
            streams.push((
                encode(name),
                cabinet(&files.collect::<Vec<_>>(), self.method),
            ));
        }
        compound(&streams)
    }
}

/// One column after the other.
fn table_data(kinds: &[u16], rows: &[Vec<Cell<'_>>], texts: &mut Vec<String>) -> Vec<u8> {
    let mut data = Vec::new();
    for (column, kind) in kinds.iter().enumerate() {
        for row in rows {
            match row[column] {
                Text("") => data.extend([0, 0]),
                Text(text) => {
                    let known = texts.iter().position(|other| other == text);
                    let place = known.unwrap_or_else(|| {
                        texts.push(text.to_owned());
                        texts.len() - 1
                    });
                    data.extend((place as u16 + 1).to_le_bytes());
                }
                Number(number) if *kind == LONG => {
                    data.extend((number as u32 + 0x8000_0000).to_le_bytes());
                }
                Number(number) => data.extend((number as u16 + 0x8000).to_le_bytes()),
            }
        }
    }
    data
}

fn encode(name: &str) -> Vec<u16> {
    let letters = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz._";
    let numbers: Vec<_> = (name.chars())
        .map(|letter| letters.find(letter).unwrap() as u16)
        .collect();
    let two = |pair: &[u16]| match pair {
        [one] => 0x4800 + one,
        _ => 0x3800 + pair[0] + pair[1] * 64,
    };
    numbers.chunks(2).map(two).collect()
}

/// All files are in one folder. Files with the same content are there only once.
pub fn cabinet(files: &[(&str, &[u8])], method: Method) -> Vec<u8> {
    let mut content: Vec<u8> = Vec::new();
    let mut known: Vec<(&[u8], usize)> = Vec::new();
    let mut list = Vec::new();
    for (name, data) in files {
        let same = known.iter().find(|(other, _)| other == data);
        let start = same.map_or(content.len(), |(_, start)| *start);
        if same.is_none() {
            known.push((data, start));
            content.extend(*data);
        }
        list.extend((data.len() as u32).to_le_bytes());
        list.extend((start as u32).to_le_bytes());
        list.extend([0; 8]);
        list.extend(name.bytes().chain([0]));
    }
    let mut blocks = Vec::new();
    for (number, block) in content.chunks(1 << 15).enumerate() {
        let packed = match method {
            Method::Stored => block.to_vec(),
            Method::Zip => {
                let mut zip = DeflateEncoder::new(b"CK".to_vec(), Compression::fast());
                zip.write_all(block).unwrap();
                zip.finish().unwrap()
            }
            // A block without compression that goes on until the end.
            Method::Lzx if number == 0 => {
                let head = 3 << 28 | (content.len() as u32) << 4;
                let mut data = [(head >> 16) as u16, head as u16]
                    .map(u16::to_le_bytes)
                    .concat();
                data.extend([1, 0, 0, 0].repeat(3));
                data.extend(block);
                data
            }
            Method::Lzx => block.to_vec(),
        };
        blocks.extend([0; 4]);
        blocks.extend((packed.len() as u16).to_le_bytes());
        blocks.extend((block.len() as u16).to_le_bytes());
        blocks.extend(packed);
    }
    let start = 36 + 8 + list.len();
    let mut cabinet = b"MSCF\0\0\0\0".to_vec();
    for number in [start + blocks.len(), 0, 44, 0] {
        cabinet.extend((number as u32).to_le_bytes());
    }
    cabinet.extend([3, 1]);
    for number in [1, files.len(), 0, 0, 0] {
        cabinet.extend((number as u16).to_le_bytes());
    }
    cabinet.extend((start as u32).to_le_bytes());
    cabinet.extend((content.len().div_ceil(1 << 15) as u16).to_le_bytes());
    let method: u16 = match method {
        Method::Stored => 0,
        Method::Zip => 1,
        Method::Lzx => 0x0f03,
    };
    cabinet.extend(method.to_le_bytes());
    [cabinet, list, blocks].concat()
}

const END: u32 = 0xffff_fffe;

/// Data in sectors of one size, and the next sector of each one.
struct Sectors(usize, Vec<u8>, Vec<u32>);

impl Sectors {
    fn add(&mut self, data: &[u8]) -> u32 {
        let start = self.2.len() as u32;
        let count = data.len().div_ceil(self.0) as u32;
        self.2
            .extend((start + 1..start + count).chain((count > 0).then_some(END)));
        self.1.extend(data);
        self.1.resize(self.2.len() * self.0, 0);
        if count == 0 { END } else { start }
    }
}

fn compound(streams: &[(Vec<u16>, Vec<u8>)]) -> Vec<u8> {
    let bytes = |numbers: &[u32]| -> Vec<u8> {
        numbers
            .iter()
            .flat_map(|number| number.to_le_bytes())
            .collect()
    };
    let mut large = Sectors(512, Vec::new(), Vec::new());
    let mut small = Sectors(64, Vec::new(), Vec::new());
    let entry = |name: &[u16], kind: u8, right: u32, child: u32, start: u32, size: usize| {
        let mut entry: Vec<u8> = name.iter().flat_map(|unit| unit.to_le_bytes()).collect();
        entry.resize(64, 0);
        entry.extend((name.len() as u16 * 2 + 2).to_le_bytes());
        entry.extend([kind, 1]);
        entry.extend(bytes(&[u32::MAX, right, child]));
        entry.resize(116, 0);
        entry.extend(bytes(&[start, size as u32, 0]));
        entry
    };
    let mut entries = Vec::new();
    for (number, (name, data)) in (1..).zip(streams) {
        let sectors = if data.len() < 4096 {
            &mut small
        } else {
            &mut large
        };
        let start = sectors.add(data);
        let right = if number < streams.len() {
            number as u32 + 1
        } else {
            u32::MAX
        };
        entries.extend(entry(name, 2, right, u32::MAX, start, data.len()));
    }
    let start = large.add(&small.1);
    let root = entry(&[u16::from(b'R')], 5, u32::MAX, 1, start, small.1.len());
    let directory = large.add(&[root, entries].concat());
    let next_small = large.add(&bytes(&small.2));

    let used = large.2.len();
    let parts = (1..).find(|parts| (used + parts) <= parts * 128).unwrap();
    large.2.resize(used + parts, END - 1);
    large.2.resize(parts * 128, u32::MAX);
    let mut header = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1".to_vec();
    header.resize(24, 0);
    header.extend([62, 0, 3, 0, 0xfe, 0xff, 9, 0, 6, 0]);
    header.resize(44, 0);
    header.extend(bytes(&[
        parts as u32,
        directory,
        0,
        4096,
        next_small,
        1,
        END,
        0,
    ]));
    header.extend(bytes(
        &(used..used + parts)
            .map(|part| part as u32)
            .collect::<Vec<_>>(),
    ));
    header.resize(512, 0xff);
    [header, large.1, bytes(&large.2)].concat()
}
