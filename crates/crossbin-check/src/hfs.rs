// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Reads HFS+, the older file system of macOS, which most disk images have. Apple
//! describes it in its Technical Note TN1150.

use std::{
    collections::HashMap,
    io::{Read, Seek},
};

use crate::{
    Error,
    dmg::{Disk, damaged, u16_at, u32_at, u64_at},
    listing::{self, File, Kind, Listing, Piece},
};

const ROOT: u64 = 2;
/// The number of the file that lists all others.
const CATALOG: u32 = 4;
/// Real trees have at most eight.
const MOST_PIECES_OF_TREE: usize = 1000;

/// Returns `None` if the disk has another file system.
pub(crate) fn list<R: Read + Seek>(disk: &mut Disk<'_, R>) -> Result<Option<Listing>, Error> {
    let mut header = [0; 512];
    // Other partitions can be shorter.
    let is_there = disk.read(1024, &mut header).is_ok();
    if !is_there || !(header.starts_with(b"H+") || header.starts_with(b"HX")) {
        return Ok(None);
    }
    let budget = disk.budget;
    let block_size = u32_at(&header, 40)?;
    if !block_size.is_power_of_two() || block_size < 512 {
        return Err(damaged("the size of its blocks is wrong"));
    }
    let mut volume = Volume {
        disk,
        block_size: block_size.into(),
    };

    // Files in more than eight pieces have the others here.
    let mut more: HashMap<u32, Vec<Piece>> = HashMap::new();
    let (size, pieces) = volume.read_content(&header[192..])?;
    volume.each_record(size, &pieces, |volume, key, data| {
        // Those of resource forks have another number. Nobody needs them here.
        if key.first() == Some(&0) {
            let file = more.entry(u32_at(key, 2)?).or_default();
            file.extend(volume.read_pieces(data)?);
        }
        Ok(())
    })?;

    let mut listing = Listing {
        root: ROOT,
        directories: HashMap::new(),
        files: Vec::new(),
    };
    let (size, mut pieces) = volume.read_content(&header[272..])?;
    pieces.extend(more.remove(&CATALOG).into_iter().flatten());
    volume.each_record(size, &pieces, |volume, key, data| {
        let kind = u16_at(data, 0)?;
        // The others lead from a number to its name.
        if ![1, 2].contains(&kind) {
            return Ok(());
        }
        let directory = u32_at(key, 0)?.into();
        let name = listing::name(&read_name(key)?, budget)?;
        let number = u32_at(data, 8)?;
        if kind == 1 {
            (listing.directories).insert(number.into(), (directory, name));
            return Ok(());
        }
        let mode = u16_at(data, 42)?;
        let (size, mut pieces) = volume.read_content(data.get(88..).unwrap_or_default())?;
        pieces.extend(more.remove(&number).into_iter().flatten());
        listing.files.push(File {
            directory,
            name,
            kind: match (data.get(41), data.get(48..52)) {
                // Another name of a file, which is in a hidden directory.
                (_, Some(b"hlnk")) => Kind::Link,
                (Some(flags), _) if flags & 0x20 != 0 => Kind::Compressed,
                _ => Kind::of_mode(mode),
            },
            mode: Some(mode).filter(|mode| *mode != 0),
            size,
            pieces,
            target: None,
        });
        Ok(())
    })?;
    Ok(Some(listing))
}

struct Volume<'d, 'a, R> {
    disk: &'d mut Disk<'a, R>,
    block_size: u64,
}

impl<R: Read + Seek> Volume<'_, '_, R> {
    /// Calls `found` with key and data of each entry in a tree. The entries are in its
    /// lowest nodes, and each of these names the next one.
    fn each_record(
        &mut self,
        tree_size: u64,
        tree: &[Piece],
        mut found: impl FnMut(&Self, &[u8], &[u8]) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if tree_size == 0 {
            return Ok(());
        }
        if tree.len() > MOST_PIECES_OF_TREE {
            return Err(damaged("a tree has too many pieces"));
        }
        let mut header = [0; 64];
        self.read_tree(tree, 0, &mut header)?;
        let mut number = u32_at(&header, 24)?;
        let size = usize::from(u16_at(&header, 32)?);
        if !size.is_power_of_two() || size < 512 {
            return Err(damaged("the size of the nodes in a tree is wrong"));
        }
        let mut node = vec![0; size];
        let mut left = tree_size / size as u64;
        while number != 0 {
            // A damaged node could name one of those before.
            left = left
                .checked_sub(1)
                .ok_or_else(|| damaged("a tree has no end"))?;
            self.read_tree(tree, u64::from(number) * size as u64, &mut node)?;
            if node[8] != 0xff {
                return Err(damaged("a tree has a wrong node"));
            }
            // The list of the places grows from the end of the node towards the entries.
            let place = |index: usize| {
                let at = size.checked_sub(2 * index);
                let at = at.ok_or_else(|| damaged("a node has too many entries"))?;
                u16_at(&node, at).map(usize::from)
            };
            for index in 1..=usize::from(u16_at(&node, 10)?) {
                let entry = node.get(place(index)?..place(index + 1)?);
                let entry = entry.ok_or_else(|| damaged("an entry is outside of its node"))?;
                let length = usize::from(u16_at(entry, 0)?);
                let (key, data) = (entry[2..].split_at_checked(length))
                    .ok_or_else(|| damaged("a key is too long"))?;
                found(self, key, data)?;
            }
            number = u32_at(&node, 0)?;
        }
        Ok(())
    }

    fn read_tree(
        &mut self,
        tree: &[Piece],
        mut place: u64,
        mut buffer: &mut [u8],
    ) -> Result<(), Error> {
        for piece in tree {
            if place < piece.size {
                let count = (piece.size - place).min(buffer.len() as u64) as usize;
                let (now, later) = buffer.split_at_mut(count);
                self.disk.read(piece.place.unwrap_or(0) + place, now)?;
                buffer = later;
                place = 0;
            } else {
                place -= piece.size;
            }
            if buffer.is_empty() {
                return Ok(());
            }
        }
        Err(damaged("a tree ends too early"))
    }

    /// `data` begins with the size of a file, and where its first pieces are.
    fn read_content(&self, data: &[u8]) -> Result<(u64, Vec<Piece>), Error> {
        let pieces = self.read_pieces(data.get(16..).unwrap_or_default())?;
        Ok((u64_at(data, 0)?, pieces))
    }

    fn read_pieces(&self, data: &[u8]) -> Result<Vec<Piece>, Error> {
        let mut pieces = Vec::new();
        for at in (0..64).step_by(8) {
            let (start, count) = (u32_at(data, at)?, u32_at(data, at + 4)?);
            if count > 0 {
                pieces.push(Piece {
                    place: Some(u64::from(start) * self.block_size),
                    size: u64::from(count) * self.block_size,
                });
            }
        }
        Ok(pieces)
    }
}

/// The name in the key of a file or directory.
fn read_name(key: &[u8]) -> Result<String, Error> {
    let length = usize::from(u16_at(key, 4)?);
    let name = key.get(6..).and_then(|rest| rest.get(..length * 2));
    let name = name.ok_or_else(|| damaged("a name is too long"))?;
    let (name, _) = name.as_chunks();
    let name: Vec<u16> = name.iter().copied().map(u16::from_be_bytes).collect();
    Ok(String::from_utf16_lossy(&name))
}
