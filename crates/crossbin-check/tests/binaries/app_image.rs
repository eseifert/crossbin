// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Builds AppImages: a program, and a SquashFS image with the files.

use std::{collections::BTreeMap, io::Write};

use flate2::{Compression, write::ZlibEncoder};

const BLOCK: usize = 1 << 12;
const TABLE_BLOCK: usize = 1 << 13;

/// Files whose content begins with `-> ` become links.
pub fn build(program: &[u8], files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut image = Image::default();
    image.data.resize(96, 0);
    let files: Vec<_> = files
        .iter()
        .map(|(name, data)| (*name, &data[..]))
        .collect();
    let root = image.directory(&files);
    let inodes = image.table(&image.inodes.clone());
    let directories = image.table(&image.directories.clone());
    let entries = image.table(&image.fragments.clone());
    let fragments = image.data.len() as u64;
    image.data.extend(entries.to_le_bytes());

    let count = image.fragments.len() as u32 / 16;
    let words = [0, 0, BLOCK as u32, count].map(u32::to_le_bytes);
    let halves = [1, 12, 0, 0, 4, 0].map(u16::to_le_bytes);
    let size = image.data.len() as u64;
    let none = u64::MAX;
    let places = [root, size, none, none, inodes, directories, fragments, none];
    let places = places.map(u64::to_le_bytes);
    let head = [
        words.as_flattened(),
        halves.as_flattened(),
        places.as_flattened(),
    ];
    image.data[..4].copy_from_slice(b"hsqs");
    image.data[4..96].copy_from_slice(&head.concat());

    let mut program = program.to_vec();
    program[8..11].copy_from_slice(b"AI\x02");
    program.extend(image.data);
    program
}

#[derive(Default)]
struct Image {
    data: Vec<u8>,
    inodes: Vec<u8>,
    directories: Vec<u8>,
    fragments: Vec<u8>,
}

/// The block of a table, and the place in it.
fn place(table: &[u8]) -> (u32, u16) {
    let block = table.len() / TABLE_BLOCK * (TABLE_BLOCK + 2);
    (block as u32, (table.len() % TABLE_BLOCK) as u16)
}

impl Image {
    fn table(&mut self, table: &[u8]) -> u64 {
        let start = self.data.len() as u64;
        for block in table.chunks(TABLE_BLOCK) {
            self.data
                .extend((block.len() as u16 | 0x8000).to_le_bytes());
            self.data.extend(block);
        }
        start
    }

    /// Returns the size, with a mark if the block is not compressed.
    fn block(&mut self, block: &[u8]) -> u32 {
        let mut packed = ZlibEncoder::new(Vec::new(), Compression::fast());
        packed.write_all(block).unwrap();
        let packed = packed.finish().unwrap();
        if packed.len() < block.len() {
            self.data.extend(&packed);
            return packed.len() as u32;
        }
        self.data.extend(block);
        block.len() as u32 | 1 << 24
    }

    fn inode(&mut self, kind: u16, content: &[u8]) -> (u32, u16) {
        let place = place(&self.inodes);
        self.inodes.extend(kind.to_le_bytes());
        self.inodes.extend([0; 14]);
        self.inodes.extend(content);
        place
    }

    fn file(&mut self, content: &[u8]) -> (u32, u16) {
        let start = self.data.len() as u32;
        let (blocks, end) = content.as_chunks::<BLOCK>();
        let sizes: Vec<_> = blocks.iter().map(|block| self.block(block)).collect();
        let number = self.fragments.len() as u32 / 16;
        self.fragments
            .extend((self.data.len() as u64).to_le_bytes());
        // The end of another file is in the same block.
        let size = self.block(&[b"other", end].concat());
        self.fragments.extend(u64::from(size).to_le_bytes());
        let words = [start, number, 5, content.len() as u32];
        let words: Vec<_> = words.into_iter().chain(sizes).collect();
        let words = words.into_iter().flat_map(u32::to_le_bytes);
        self.inode(2, &words.collect::<Vec<_>>())
    }

    fn directory(&mut self, files: &[(&str, &[u8])]) -> u64 {
        let mut entries: BTreeMap<&str, Vec<(&str, &[u8])>> = BTreeMap::new();
        for (path, data) in files {
            let (name, rest) = path.split_once('/').unwrap_or((path, ""));
            entries.entry(name).or_default().push((rest, data));
        }
        let mut list = Vec::new();
        for (name, files) in entries {
            let (kind, (block, offset)) = match files[..] {
                [("", [b'-', b'>', b' ', to @ ..])] => {
                    let size = (to.len() as u32).to_le_bytes();
                    (3, self.inode(3, &[&[1, 0, 0, 0], &size, to].concat()))
                }
                [("", data)] => (2, self.file(data)),
                _ => {
                    let inode = self.directory(&files);
                    (1, ((inode >> 16) as u32, inode as u16))
                }
            };
            list.extend([0, block, 0].map(u32::to_le_bytes).as_flattened());
            let entry = [offset, 0, kind, name.len() as u16 - 1];
            list.extend(entry.map(u16::to_le_bytes).as_flattened());
            list.extend(name.bytes());
        }
        let (block, offset) = place(&self.directories);
        self.directories.extend(&list);
        let words = [block, 0].map(u32::to_le_bytes);
        let halves = [list.len() as u16 + 3, offset, 0, 0].map(u16::to_le_bytes);
        let content = [words.as_flattened(), halves.as_flattened()].concat();
        let (block, offset) = self.inode(1, &content);
        u64::from(block) << 16 | u64::from(offset)
    }
}
