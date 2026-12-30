// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Reads APFS, the file system of macOS since 10.13. Apple describes it in the "Apple
//! File System Reference". Everything is in blocks, and most lists are trees of blocks.

use std::{
    collections::HashMap,
    io::{Read, Seek},
};

use crate::{
    Error,
    dmg::{Disk, damaged},
    listing::{self, File, Kind, Listing, Piece},
};

const ROOT: u64 = 2;
/// Every block of a list begins with a header of this size.
const HEADER: usize = 32;

/// Returns `None` if the disk has another file system, or an encrypted one.
pub(crate) fn list<R: Read + Seek>(disk: &mut Disk<'_, R>) -> Result<Option<Listing>, Error> {
    let mut start = [0; 4096];
    if disk.read(0, &mut start).is_err() || start[HEADER..][..4] != *b"NXSB" {
        return Ok(None);
    }
    let block_size = u32_at(&start, 36)?;
    if !block_size.is_power_of_two() || !(1 << 12..=1 << 16).contains(&block_size) {
        return Err(damaged("the size of its blocks is wrong"));
    }
    let mut container = Container {
        disk,
        block_size: block_size as usize,
    };
    let newest = container.newest(&start)?;
    let volumes = container.places(u64_at(&newest, 160)?)?;
    // Real images have a single volume. A container has space for the numbers of 100.
    for index in 0..100 {
        let number = u64_at(&newest, 184 + index * 8)?;
        let Some(place) = volumes.get(&number).filter(|_| number != 0) else {
            continue;
        };
        let volume = container.block(*place)?;
        if volume[HEADER..][..4] != *b"APSB" {
            return Err(damaged("a volume is not where it should be"));
        }
        // Without this flag, everything is encrypted.
        if u64_at(&volume, 264)? & 1 == 0 {
            return Ok(None);
        }
        return container.list_volume(&volume).map(Some);
    }
    Ok(None)
}

struct Container<'d, 'a, R> {
    disk: &'d mut Disk<'a, R>,
    block_size: usize,
}

/// What the entries about one file say.
struct Inode {
    kind: Kind,
    mode: u16,
    size: u64,
    /// The number under which its pieces are listed.
    content: u64,
}

impl<R: Read + Seek> Container<'_, '_, R> {
    fn block(&mut self, number: u64) -> Result<Vec<u8>, Error> {
        let mut block = vec![0; self.block_size];
        let place = number.saturating_mul(self.block_size as u64);
        self.disk.read(place, &mut block)?;
        Ok(block)
    }

    /// The first block of the container may be older than its copies in another place.
    fn newest(&mut self, first: &[u8]) -> Result<Vec<u8>, Error> {
        /// Real ones have some hundred.
        const MOST: u32 = 1 << 16;
        let mut newest = first.to_vec();
        let (count, place) = (u32_at(first, 104)?, u64_at(first, 112)?);
        for index in 0..count.min(MOST) {
            let block = self.block(place.saturating_add(index.into()))?;
            let is_copy = block[HEADER..][..4] == *b"NXSB";
            if is_copy && u64_at(&block, 16)? > u64_at(&newest, 16)? {
                newest = block;
            }
        }
        Ok(newest)
    }

    /// Reads a table that says where the block with a certain number is.
    fn places(&mut self, table: u64) -> Result<HashMap<u64, u64>, Error> {
        let budget = self.disk.budget;
        let table = self.block(table)?;
        let mut newest: HashMap<u64, (u64, u64)> = HashMap::new();
        self.each_record(u64_at(&table, 48)?, None, |key, value| {
            budget.keep(size_of::<(u64, u64, u64)>());
            let (number, version) = (u64_at(key, 0)?, u64_at(key, 8)?);
            let place = newest.entry(number).or_default();
            *place = (*place).max((version, u64_at(value, 8)?));
            Ok(())
        })?;
        let places = newest.into_iter();
        Ok(places.map(|(number, (_, place))| (number, place)).collect())
    }

    fn list_volume(&mut self, volume: &[u8]) -> Result<Listing, Error> {
        let budget = self.disk.budget;
        // Names have a checksum in front if some of them count as the same.
        let has_checksums = u64_at(volume, 56)? & (1 | 8) != 0;
        let places = self.places(u64_at(volume, 128)?)?;
        let root = places.get(&u64_at(volume, 136)?);
        let root = *root.ok_or_else(|| damaged("the list of all files is missing"))?;

        let mut directories = HashMap::new();
        let mut names = Vec::new();
        let mut inodes: HashMap<u64, Inode> = HashMap::new();
        let mut pieces: HashMap<u64, Vec<(u64, Piece)>> = HashMap::new();
        let mut targets = HashMap::new();
        let block_size = self.block_size as u64;
        self.each_record(root, Some(&places), |key, value| {
            let start = u64_at(key, 0)?;
            let number = start & ((1 << 60) - 1);
            match start >> 60 {
                3 => {
                    budget.keep(size_of::<Inode>());
                    inodes.insert(number, read_inode(value)?);
                }
                // An attribute, which is a link if it has this name.
                4 if key.get(10..) == Some(b"com.apple.fs.symlink\0") => {
                    let to = value.get(4..).and_then(|to| to.strip_suffix(b"\0"));
                    let to = String::from_utf8_lossy(to.unwrap_or_default());
                    budget.keep(to.len());
                    targets.insert(number, to.into_owned());
                }
                8 => {
                    budget.keep(size_of::<Piece>());
                    let place = u64_at(value, 8)?;
                    let piece = Piece {
                        place: (place != 0).then(|| place.saturating_mul(block_size)),
                        size: u64_at(value, 0)? & ((1 << 56) - 1),
                    };
                    let file = pieces.entry(number).or_default();
                    file.push((u64_at(key, 8)?, piece));
                }
                9 => {
                    let name = key.get(if has_checksums { 12 } else { 10 }..);
                    let name = name.and_then(|name| name.strip_suffix(b"\0"));
                    let name = name.ok_or_else(|| damaged("a file has no name"))?;
                    let name = listing::name(&String::from_utf8_lossy(name), budget)?;
                    let file = u64_at(value, 0)?;
                    match u16_at(value, 16)? & 0xf {
                        4 => drop(directories.insert(file, (number, name))),
                        _ => names.push((number, name, file)),
                    }
                }
                _ => {}
            }
            Ok(())
        })?;

        let mut files = Vec::new();
        for (directory, name, number) in names {
            let inode = inodes.get(&number);
            let inode = inode.ok_or_else(|| damaged("a file has only a name"))?;
            let pieces = pieces.get(&inode.content).map_or(&[][..], Vec::as_slice);
            // A file can have several names.
            let target = targets.get(&number).map_or(0, String::len);
            budget.keep(size_of_val(pieces) + target);
            budget.check()?;
            files.push(File {
                directory,
                name,
                kind: inode.kind,
                mode: Some(inode.mode),
                size: inode.size,
                pieces: in_order(pieces),
                target: targets.get(&number).cloned(),
            });
        }
        Ok(Listing {
            root: ROOT,
            directories,
            files,
        })
    }

    /// Calls `found` with key and value of each entry in a tree, in no particular order.
    /// `places` tells where the blocks below the first one are, if they do not have the
    /// place itself.
    fn each_record(
        &mut self,
        root: u64,
        places: Option<&HashMap<u64, u64>>,
        mut found: impl FnMut(&[u8], &[u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        /// Four billion entries need fewer. A damaged tree could contain itself.
        const DEEPEST: usize = 16;
        let mut level = vec![root];
        for _ in 0..DEEPEST {
            let mut next = Vec::new();
            for place in level {
                let node = Node::of(self.block(place)?)?;
                for index in 0..node.count {
                    let (key, value) = node.entry(index)?;
                    if node.is_leaf {
                        found(key, value)?;
                        continue;
                    }
                    self.disk.budget.keep(size_of::<u64>());
                    let number = u64_at(value, 0)?;
                    let place = match places {
                        Some(places) => places.get(&number).copied(),
                        None => Some(number),
                    };
                    next.push(place.ok_or_else(|| damaged("a part of a tree is missing"))?);
                }
            }
            if next.is_empty() {
                return Ok(());
            }
            // In the order on the disk, no part of the image has to be unpacked twice.
            next.sort_unstable();
            level = next;
        }
        Err(damaged("a tree has no end"))
    }
}

/// A block of a tree: a list of the places of all entries, then the keys, and the values
/// at the end.
struct Node {
    block: Vec<u8>,
    is_leaf: bool,
    /// The list has no sizes, as all entries have the same.
    is_fixed: bool,
    count: usize,
    list: usize,
    keys: usize,
    values_end: usize,
}

impl Node {
    fn of(block: Vec<u8>) -> Result<Self, Error> {
        /// The first block of a tree has some notes about it at its end.
        const NOTES: usize = 40;
        /// Where the list can begin.
        const CONTENT: usize = 56;
        let flags = u16_at(&block, 32)?;
        let list = CONTENT + usize::from(u16_at(&block, 40)?);
        Ok(Self {
            is_leaf: flags & 2 != 0,
            is_fixed: flags & 4 != 0,
            count: u32_at(&block, 36)? as usize,
            list,
            keys: list + usize::from(u16_at(&block, 42)?),
            values_end: block.len() - if flags & 1 != 0 { NOTES } else { 0 },
            block,
        })
    }

    fn entry(&self, index: usize) -> Result<(&[u8], &[u8]), Error> {
        let number = |index: usize| {
            let at = self.list.saturating_add(index.saturating_mul(2));
            u16_at(&self.block, at).map(usize::from)
        };
        // With fixed sizes, only the beginning of each is needed.
        let (key, key_size, value, value_size) = match self.is_fixed {
            true => (number(index * 2)?, None, number(index * 2 + 1)?, None),
            false => (
                number(index * 4)?,
                Some(number(index * 4 + 1)?),
                number(index * 4 + 2)?,
                Some(number(index * 4 + 3)?),
            ),
        };
        let part = |start: Option<usize>, size: Option<usize>| {
            let rest = self.block.get(start?..)?;
            size.map_or(Some(rest), |size| rest.get(..size))
        };
        let key = part(self.keys.checked_add(key), key_size);
        let value = part(self.values_end.checked_sub(value), value_size);
        (key.zip(value)).ok_or_else(|| damaged("an entry is outside of its block"))
    }
}

fn read_inode(value: &[u8]) -> Result<Inode, Error> {
    /// The field with the size of the content.
    const SIZE: u8 = 8;
    let mode = u16_at(value, 80)?;
    let is_compressed = u32_at(value, 68)? & 0x20 != 0;
    let mut inode = Inode {
        kind: match Kind::of_mode(mode) {
            Kind::File if is_compressed => Kind::Compressed,
            kind => kind,
        },
        mode,
        size: 0,
        content: u64_at(value, 8)?,
    };
    // A list of fields follows, with the kind and size of each, and then their content.
    let fields = value.get(92..).unwrap_or_default();
    if fields.is_empty() {
        return Ok(inode);
    }
    let count = usize::from(u16_at(fields, 0)?);
    let mut place = 4 + count * 4;
    for index in 0..count {
        let at = 4 + index * 4;
        if fields.get(at) == Some(&SIZE) {
            inode.size = u64_at(fields, place)?;
        }
        place += usize::from(u16_at(fields, at + 2)?).next_multiple_of(8);
    }
    Ok(inode)
}

/// Puts the pieces of a file in order, with holes where there are none.
fn in_order(pieces: &[(u64, Piece)]) -> Vec<Piece> {
    let mut pieces: Vec<_> = pieces.iter().collect();
    pieces.sort_by_key(|(start, _)| *start);
    let mut found = Vec::new();
    let mut end = 0;
    for (start, piece) in pieces {
        if *start > end {
            found.push(Piece {
                place: None,
                size: start - end,
            });
        }
        found.push(piece.clone());
        end = start.saturating_add(piece.size);
    }
    found
}

fn u16_at(data: &[u8], at: usize) -> Result<u16, Error> {
    bytes_at(data, at).map(u16::from_le_bytes)
}

fn u32_at(data: &[u8], at: usize) -> Result<u32, Error> {
    bytes_at(data, at).map(u32::from_le_bytes)
}

fn u64_at(data: &[u8], at: usize) -> Result<u64, Error> {
    bytes_at(data, at).map(u64::from_le_bytes)
}

fn bytes_at<const N: usize>(data: &[u8], at: usize) -> Result<[u8; N], Error> {
    let bytes = data.get(at..).and_then(|rest| rest.first_chunk());
    bytes
        .copied()
        .ok_or_else(|| damaged("a table is too short"))
}
