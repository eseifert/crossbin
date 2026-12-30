// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Reads the files in a SquashFS image, which most AppImages contain. The
//! format is described in <https://dr-emann.github.io/squashfs/squashfs.html>.
//!
//! All numbers in an image may be wrong on purpose, so nothing is reserved in
//! advance, and lists are read one entry after the other.

use std::{
    collections::HashMap,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    rc::Rc,
};

use crate::{
    Error,
    archive::{Budget, Compression, Item, LONGEST_LINK, Visit},
};

/// Names and places are in blocks of this size.
const TABLE_BLOCK: u64 = 1 << 13;
/// Directories inside of each other. A damaged one could contain itself.
const DEEPEST: usize = 64;
const NO_FRAGMENT: u32 = u32::MAX;

pub(crate) struct Squashfs<'a, R> {
    image: R,
    budget: &'a Budget,
    /// Where the image begins in the file.
    start: u64,
    compression: Compression,
    block_size: u32,
    inodes: u64,
    directories: u64,
    fragments: u64,
    /// Blocks of the tables, by their place, with the place of the next one.
    tables: HashMap<u64, (Rc<[u8]>, u64)>,
    /// The end of many small files is in the same block.
    fragment: Option<(u32, Rc<[u8]>)>,
}

/// A place in a table that goes on in the next block.
#[derive(Clone, Copy)]
struct Place {
    block: u64,
    offset: usize,
}

enum Node {
    Directory {
        list: Place,
        size: u32,
    },
    File {
        start: u64,
        size: u64,
        /// The number of the fragment, and where the file begins in it.
        fragment: (u32, u32),
        /// The list with the size of each block.
        blocks: Place,
    },
    Link(PathBuf),
    Other,
}

fn damaged(what: &str) -> Error {
    Error::Malformed(format!("SquashFS: {what}"))
}

impl<'a, R: Read + Seek> Squashfs<'a, R> {
    /// Returns `None` if there is something else at this place.
    pub fn open(
        mut image: R,
        start: u64,
        budget: &'a Budget,
    ) -> Result<Option<(Self, Root)>, Error> {
        image.seek(SeekFrom::Start(start))?;
        let mut head = Vec::new();
        (&mut image).take(96).read_to_end(&mut head)?;
        if !head.starts_with(b"hsqs") {
            return Ok(None);
        }
        let mut head = Fields(&head);
        let _magic = head.u32()?;
        let (_inodes, _time) = (head.u32()?, head.u32()?);
        let (block_size, _fragments) = (head.u32()?, head.u32()?);
        let compression = match head.u16()? {
            1 => Compression::Zlib,
            4 => Compression::Xz,
            6 => Compression::Zstd,
            _ => return Ok(None),
        };
        let (_log, _flags, _ids) = (head.u16()?, head.u16()?, head.u16()?);
        let version = (head.u16()?, head.u16()?);
        if version != (4, 0) || !(1 << 12..=1 << 20).contains(&block_size) {
            return Err(damaged("unknown version"));
        }
        let root = Root(head.u64()?);
        let (_size, _owners, _attributes) = (head.u64()?, head.u64()?, head.u64()?);
        let squashfs = Self {
            image,
            budget,
            start,
            compression,
            block_size,
            inodes: head.u64()?,
            directories: head.u64()?,
            fragments: head.u64()?,
            tables: HashMap::new(),
            fragment: None,
        };
        Ok(Some((squashfs, root)))
    }

    pub fn each_file(&mut self, root: Root, visit: Visit<'_>) -> Result<(), Error> {
        self.each_in(root.0, Path::new(""), 0, visit)
    }

    fn each_in(
        &mut self,
        node: u64,
        dir: &Path,
        depth: usize,
        visit: Visit<'_>,
    ) -> Result<(), Error> {
        let Node::Directory { mut list, size } = self.node(node)? else {
            return Err(damaged("a file instead of a directory"));
        };
        if depth > DEEPEST {
            return Err(damaged("too many directories inside of each other"));
        }
        // The size counts three bytes for `.` and `..`, which are not there.
        let mut left = u64::from(size.saturating_sub(3));
        while left > 0 {
            let head: [u8; 12] = self.read_table(&mut list)?;
            let mut head = Fields(&head);
            let (count, nodes) = (head.u32()?, head.u32()?);
            left = left.saturating_sub(12);
            // Files and links have their names in groups of up to 256.
            for _ in 0..=count.min(255) {
                let entry: [u8; 8] = self.read_table(&mut list)?;
                let mut entry = Fields(&entry);
                let (offset, _number) = (entry.u16()?, entry.u16()?);
                let (kind, length) = (entry.u16()?, entry.u16()?);
                let mut name = vec![0; usize::from(length) + 1];
                self.read_table_into(&mut list, &mut name)?;
                left = left.saturating_sub(8 + name.len() as u64);
                let path = dir.join(file_name(&name)?);
                self.budget.file()?;
                let node = u64::from(nodes) << 16 | u64::from(offset);
                match kind {
                    1 => self.each_in(node, &path, depth + 1, visit)?,
                    2 => match self.node(node)? {
                        Node::File {
                            start,
                            size,
                            fragment,
                            blocks,
                        } => {
                            let mut content = Content {
                                place: start,
                                left: size,
                                fragment,
                                blocks,
                                block: Rc::default(),
                                at: 0,
                                squashfs: self,
                            };
                            visit(&path, Item::file(&mut content));
                            self.budget.check()?;
                        }
                        _ => return Err(damaged("something else instead of a file")),
                    },
                    3 => match self.node(node)? {
                        Node::Link(to) => visit(&path, Item::Link(Some(to))),
                        _ => return Err(damaged("something else instead of a link")),
                    },
                    // Devices, for example.
                    _ => visit(&path, Item::Link(None)),
                }
            }
        }
        Ok(())
    }

    fn node(&mut self, node: u64) -> Result<Node, Error> {
        let mut place = Place {
            block: self.inodes.saturating_add(node >> 16),
            offset: (node & 0xffff) as usize,
        };
        let head: [u8; 16] = self.read_table(&mut place)?;
        let list = |directories: u64, block: u32, offset: u16| Place {
            block: directories.saturating_add(block.into()),
            offset: offset.into(),
        };
        Ok(match Fields(&head).u16()? {
            1 => {
                let data: [u8; 16] = self.read_table(&mut place)?;
                let mut data = Fields(&data);
                let (block, _links) = (data.u32()?, data.u32()?);
                let (size, offset) = (data.u16()?, data.u16()?);
                Node::Directory {
                    list: list(self.directories, block, offset),
                    size: size.into(),
                }
            }
            8 => {
                let data: [u8; 24] = self.read_table(&mut place)?;
                let mut data = Fields(&data);
                let (_links, size, block) = (data.u32()?, data.u32()?, data.u32()?);
                let (_parent, _index, offset) = (data.u32()?, data.u16()?, data.u16()?);
                Node::Directory {
                    list: list(self.directories, block, offset),
                    size,
                }
            }
            2 => {
                let data: [u8; 16] = self.read_table(&mut place)?;
                let mut data = Fields(&data);
                Node::File {
                    start: data.u32()?.into(),
                    fragment: (data.u32()?, data.u32()?),
                    size: data.u32()?.into(),
                    blocks: place,
                }
            }
            9 => {
                let data: [u8; 40] = self.read_table(&mut place)?;
                let mut data = Fields(&data);
                let (start, size) = (data.u64()?, data.u64()?);
                let (_holes, _links) = (data.u64()?, data.u32()?);
                Node::File {
                    start,
                    fragment: (data.u32()?, data.u32()?),
                    size,
                    blocks: place,
                }
            }
            3 | 10 => {
                let data: [u8; 8] = self.read_table(&mut place)?;
                let mut data = Fields(&data);
                let (_links, size) = (data.u32()?, data.u32()?);
                if u64::from(size) > LONGEST_LINK {
                    return Err(damaged("a link is too long"));
                }
                let mut to = vec![0; size as usize];
                self.read_table_into(&mut place, &mut to)?;
                Node::Link(String::from_utf8_lossy(&to).into_owned().into())
            }
            _ => Node::Other,
        })
    }

    fn read_table<const N: usize>(&mut self, place: &mut Place) -> Result<[u8; N], Error> {
        let mut data = [0; N];
        self.read_table_into(place, &mut data)?;
        Ok(data)
    }

    fn read_table_into(&mut self, place: &mut Place, mut data: &mut [u8]) -> Result<(), Error> {
        while !data.is_empty() {
            let (block, next) = self.table_block(place.block)?;
            let rest = block.get(place.offset..).unwrap_or_default();
            if rest.is_empty() && place.offset != block.len() {
                return Err(damaged("a place is outside of its table"));
            }
            let count = rest.len().min(data.len());
            let (now, later) = data.split_at_mut(count);
            now.copy_from_slice(&rest[..count]);
            data = later;
            place.offset += count;
            if place.offset == block.len() {
                *place = Place {
                    block: next,
                    offset: 0,
                };
            }
        }
        Ok(())
    }

    /// Returns the block and the place of the next one.
    fn table_block(&mut self, place: u64) -> Result<(Rc<[u8]>, u64), Error> {
        if let Some((block, next)) = self.tables.get(&place) {
            return Ok((block.clone(), *next));
        }
        self.seek(place)?;
        let mut head = [0; 2];
        self.image.read_exact(&mut head)?;
        let head = u16::from_le_bytes(head);
        let size = u32::from(head & 0x7fff);
        let block = self.read_block(size, head & 0x8000 == 0, TABLE_BLOCK)?;
        if block.is_empty() {
            return Err(damaged("an empty table"));
        }
        // Enough for all directories that are open, and little memory.
        if self.tables.len() >= 256 {
            self.tables.clear();
        }
        let next = place.saturating_add(2 + u64::from(size));
        self.tables.insert(place, (block.clone(), next));
        Ok((block, next))
    }

    fn fragment(&mut self, number: u32) -> Result<Rc<[u8]>, Error> {
        if let Some((_, block)) = self.fragment.as_ref().filter(|(known, _)| *known == number) {
            return Ok(block.clone());
        }
        // A list of places, each for a block with 512 entries.
        self.seek((self.fragments).saturating_add(u64::from(number / 512) * 8))?;
        let mut place = [0; 8];
        self.image.read_exact(&mut place)?;
        let mut place = Place {
            block: u64::from_le_bytes(place),
            offset: (number % 512) as usize * 16,
        };
        let entry: [u8; 16] = self.read_table(&mut place)?;
        let mut entry = Fields(&entry);
        let (start, size) = (entry.u64()?, entry.u32()?);
        self.seek(start)?;
        let block = self.data_block(size)?;
        self.fragment = Some((number, block.clone()));
        Ok(block)
    }

    fn data_block(&mut self, size: u32) -> Result<Rc<[u8]>, Error> {
        const AS_IT_IS: u32 = 1 << 24;
        let largest = self.block_size;
        self.read_block(size & (AS_IT_IS - 1), size & AS_IT_IS == 0, largest.into())
    }

    fn read_block(&mut self, size: u32, packed: bool, largest: u64) -> Result<Rc<[u8]>, Error> {
        let mut data = Vec::new();
        (&mut self.image).take(size.into()).read_to_end(&mut data)?;
        if data.len() != size as usize {
            return Err(damaged("the end is missing"));
        }
        if packed {
            let mut all = Vec::new();
            let unpacked = self.compression.unpack(&data[..]);
            unpacked.take(largest + 1).read_to_end(&mut all)?;
            data = all;
        }
        if data.len() as u64 > largest {
            return Err(damaged("a block is too large"));
        }
        self.budget.spend(data.len())?;
        Ok(data.into())
    }

    fn seek(&mut self, place: u64) -> Result<(), Error> {
        let place = self.start.saturating_add(place);
        self.image.seek(SeekFrom::Start(place))?;
        Ok(())
    }
}

/// The directory that contains all others.
pub(crate) struct Root(u64);

/// A name without any directory.
fn file_name(name: &[u8]) -> Result<PathBuf, Error> {
    let name = String::from_utf8_lossy(name);
    if name.contains(['/', '\\']) || [".", ".."].contains(&&*name) {
        return Err(damaged("a name with a directory"));
    }
    Ok(PathBuf::from(name.into_owned()))
}

/// Takes one number after the other.
struct Fields<'a>(&'a [u8]);

impl Fields<'_> {
    fn bytes<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let (first, rest) = self
            .0
            .split_first_chunk()
            .ok_or_else(|| damaged("too short"))?;
        self.0 = rest;
        Ok(*first)
    }

    fn u16(&mut self) -> Result<u16, Error> {
        self.bytes().map(u16::from_le_bytes)
    }

    fn u32(&mut self) -> Result<u32, Error> {
        self.bytes().map(u32::from_le_bytes)
    }

    fn u64(&mut self) -> Result<u64, Error> {
        self.bytes().map(u64::from_le_bytes)
    }
}

/// The content of a file: whole blocks, and the rest in a fragment.
struct Content<'a, 'b, R> {
    squashfs: &'a mut Squashfs<'b, R>,
    /// Where the next block is.
    place: u64,
    left: u64,
    fragment: (u32, u32),
    blocks: Place,
    block: Rc<[u8]>,
    at: usize,
}

impl<R: Read + Seek> Content<'_, '_, R> {
    fn next_block(&mut self) -> Result<(), Error> {
        let full = u64::from(self.squashfs.block_size);
        let (number, offset) = self.fragment;
        self.at = 0;
        if self.left < full && number != NO_FRAGMENT {
            self.block = self.squashfs.fragment(number)?;
            self.at = offset as usize;
        } else {
            let size = self.squashfs.read_table(&mut self.blocks)?;
            let size = u32::from_le_bytes(size);
            if size == 0 {
                // A hole in the file.
                self.block = vec![0; self.left.min(full) as usize].into();
            } else {
                self.squashfs.seek(self.place)?;
                self.block = self.squashfs.data_block(size)?;
                self.place = self.place.saturating_add((size & 0xff_ffff).into());
            }
        }
        if self.at >= self.block.len() {
            return Err(damaged("a file ends too early"));
        }
        Ok(())
    }
}

impl<R: Read + Seek> Read for Content<'_, '_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 || buffer.is_empty() {
            return Ok(0);
        }
        if self.at >= self.block.len() {
            self.next_block().map_err(io::Error::other)?;
        }
        let rest = self.block.get(self.at..).unwrap_or_default();
        let most = usize::try_from(self.left).unwrap_or(usize::MAX);
        let count = rest.len().min(buffer.len()).min(most);
        buffer[..count].copy_from_slice(&rest[..count]);
        self.at += count;
        self.left -= count as u64;
        // Holes and fragments give much without unpacking anything.
        let budget = self.squashfs.budget;
        budget.spend(count).map_err(io::Error::other)?;
        Ok(count)
    }
}
