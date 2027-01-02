// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Unpacks the archives of 7-Zip. The format is described in `7zFormat.txt` of the
//! [LZMA SDK].
//!
//! [LZMA SDK]: https://www.7-zip.org/sdk.html

use std::{
    cell::RefCell,
    io::{self, BufReader, Read, SeekFrom},
};

use lzma_rust2::{
    Lzma2Reader,
    filter::{bcj::BcjReader, bcj2::Bcj2Reader, delta::DeltaReader},
};

use crate::{
    Error,
    archive::{Budget, Compression, Item, Seekable, Visit, cut_off, is_executable, lzma},
};

pub(crate) const MAGIC: &[u8] = b"7z\xbc\xaf\x27\x1c";

/// How much of a file may have to stay in memory. The largest window that 7-Zip offers in
/// its menus has 512 MB without the setting for more.
const MOST_MEMORY: u64 = (1 << 29) + (1 << 26);

/// The list of the files. Real archives with ten thousands of files need a few megabytes.
const LARGEST_LIST: u64 = 1 << 26;

// What the parts of the list begin with.
const END: u8 = 0;
const LIST: u8 = 1;
const PROPERTIES: u8 = 2;
const STREAMS: u8 = 4;
const FILES: u8 = 5;
const PACKED: u8 = 6;
const UNPACKED: u8 = 7;
const PARTS: u8 = 8;
const SIZES: u8 = 9;
const CHECKSUMS: u8 = 10;
const FOLDERS: u8 = 11;
const FOLDER_SIZES: u8 = 12;
const PART_COUNTS: u8 = 13;
const WITHOUT_CONTENT: u8 = 14;
const NAMES: u8 = 17;
const ATTRIBUTES: u8 = 21;
const PACKED_LIST: u8 = 23;

fn damaged() -> Error {
    Error::Malformed("the list of its files is damaged".into())
}

pub(crate) fn each_file(
    mut data: Box<dyn Seekable>,
    budget: &Budget,
    visit: Visit<'_>,
) -> Result<(), Error> {
    let mut start = [0; 32];
    data.read_exact(&mut start)?;
    if !start.starts_with(MAGIC) {
        return Err(Error::Malformed("it is no archive of 7-Zip".into()));
    }
    let mut numbers = List(&start[12..28]);
    let (at, size) = (numbers.u64()?, numbers.u64()?);
    if size == 0 {
        return Ok(());
    }
    let data = RefCell::new(data);
    let mut list = Vec::new();
    let at = at.checked_add(32).ok_or_else(damaged)?;
    let part = Part {
        data: &data,
        at,
        left: size,
    };
    part.take(LARGEST_LIST).read_to_end(&mut list)?;
    if (list.len() as u64) < size.min(LARGEST_LIST) {
        return Err(cut_off());
    }
    // It can be packed itself, and then again.
    for _ in 0..4 {
        if list.first() != Some(&PACKED_LIST) {
            break;
        }
        let streams = Streams::read(&mut List(&list[1..]))?;
        let mut unpacked = Vec::new();
        if let Some(folder) = streams.folders.first() {
            let content = budget.meter(folder.open(&data, &streams)?);
            content.take(LARGEST_LIST).read_to_end(&mut unpacked)?;
        }
        drop(streams);
        list = unpacked;
    }
    if !budget.keep(list.len()) {
        return budget.check();
    }
    let (streams, files) = read_list(&mut List(&list))?;

    let mut complete = true;
    let mut files = files.into_iter().filter(|file| file.has_content);
    for folder in &streams.folders {
        let mut content = match folder.open(&data, &streams) {
            Ok(content) => budget.meter(content),
            // Encrypted, or packed in a way that is rare.
            Err(Error::Unopened) => {
                complete = false;
                files.by_ref().take(folder.parts.len()).for_each(drop);
                continue;
            }
            Err(e) => return Err(e),
        };
        for size in &folder.parts {
            let file = files.next().ok_or_else(damaged)?;
            budget.file()?;
            let mut part = (&mut content).take(*size);
            // 7-Zip stores the permissions of Linux and macOS in the upper half.
            let mode = match file.attributes & 0x8000 {
                0 => 0,
                _ => file.attributes >> 16,
            };
            let item = match mode & 0o170_000 {
                0o120_000 => Item::link(&mut part),
                _ => Item::File {
                    data: &mut part,
                    executable: Some(is_executable(mode)),
                },
            };
            visit(file.name.as_ref(), item);
            io::copy(&mut part, &mut io::sink())?;
            if part.limit() > 0 {
                return Err(cut_off());
            }
            budget.check()?;
        }
    }
    complete.then_some(()).ok_or(Error::Unopened)
}

struct File {
    name: String,
    has_content: bool,
    attributes: u32,
}

fn read_list<'a>(list: &mut List<'a>) -> Result<(Streams<'a>, Vec<File>), Error> {
    let mut streams = Streams::default();
    let mut files = Vec::new();
    if list.byte()? != LIST {
        return Err(damaged());
    }
    loop {
        match list.byte()? {
            END => return Ok((streams, files)),
            PROPERTIES => while list.property()?.is_some() {},
            STREAMS => streams = Streams::read(list)?,
            FILES => files = read_files(list)?,
            _ => return Err(damaged()),
        }
    }
}

fn read_files(list: &mut List<'_>) -> Result<Vec<File>, Error> {
    let count = list.count()?;
    let mut names = Vec::new();
    let mut empty = vec![false; count];
    let mut attributes = vec![0; count];
    while let Some((kind, mut content)) = list.property()? {
        match kind {
            NAMES => {
                content.only_here()?;
                let letters = content.0.as_chunks().0.iter();
                let letters: Vec<u16> = letters.map(|two| u16::from_le_bytes(*two)).collect();
                let all = letters.split(|letter| *letter == 0);
                names = all.take(count).map(String::from_utf16_lossy).collect();
            }
            WITHOUT_CONTENT => empty = content.bits(count)?,
            ATTRIBUTES => {
                let known = content.known(count)?;
                content.only_here()?;
                let known = attributes.iter_mut().zip(known).filter(|(_, known)| *known);
                for (value, _) in known {
                    *value = content.u32()?;
                }
            }
            _ => {}
        }
    }
    if names.len() != count {
        return Err(damaged());
    }
    let files = names.into_iter().zip(empty).zip(attributes);
    let files = files.map(|((name, empty), attributes)| File {
        name,
        has_content: !empty,
        attributes,
    });
    Ok(files.collect())
}

/// What is packed, and how.
#[derive(Default)]
struct Streams<'a> {
    at: u64,
    packed: Vec<u64>,
    folders: Vec<Folder<'a>>,
}

/// Files that are packed together.
struct Folder<'a> {
    coders: Vec<Coder<'a>>,
    /// Which input gets what comes out of which coder.
    links: Vec<(usize, usize)>,
    /// The inputs that are in the archive, which follow each other there.
    packed: Vec<usize>,
    first_packed: usize,
    /// What comes out of each coder.
    sizes: Vec<u64>,
    has_checksum: bool,
    /// The sizes of its files.
    parts: Vec<u64>,
}

struct Coder<'a> {
    id: &'a [u8],
    options: &'a [u8],
    first_input: usize,
    inputs: usize,
}

impl<'a> Streams<'a> {
    fn read(list: &mut List<'a>) -> Result<Self, Error> {
        let mut streams = Self::default();
        loop {
            match list.byte()? {
                END => return Ok(streams),
                PACKED => {
                    streams.at = list.number()?;
                    let count = list.count()?;
                    loop {
                        match list.byte()? {
                            END => break,
                            SIZES => streams.packed = list.numbers(count)?,
                            CHECKSUMS => _ = list.checksums(count)?,
                            _ => return Err(damaged()),
                        }
                    }
                }
                UNPACKED => streams.read_folders(list)?,
                PARTS => streams.read_parts(list)?,
                _ => return Err(damaged()),
            }
        }
    }

    fn read_folders(&mut self, list: &mut List<'a>) -> Result<(), Error> {
        list.expect(FOLDERS)?;
        let count = list.count()?;
        list.only_here()?;
        let mut first_packed = 0;
        for _ in 0..count {
            let folder = Folder::read(list, first_packed)?;
            first_packed += folder.packed.len();
            self.folders.push(folder);
        }
        list.expect(FOLDER_SIZES)?;
        for folder in &mut self.folders {
            folder.sizes = list.numbers(folder.coders.len())?;
            folder.parts = vec![folder.size()?];
        }
        loop {
            match list.byte()? {
                END => return Ok(()),
                CHECKSUMS => {
                    let known = list.checksums(count)?;
                    for (folder, known) in self.folders.iter_mut().zip(known) {
                        folder.has_checksum = known;
                    }
                }
                _ => return Err(damaged()),
            }
        }
    }

    fn read_parts(&mut self, list: &mut List<'a>) -> Result<(), Error> {
        let mut kind = list.byte()?;
        let mut counts = vec![1; self.folders.len()];
        if kind == PART_COUNTS {
            counts = list.numbers(counts.len())?;
            kind = list.byte()?;
        }
        let has_sizes = kind == SIZES;
        let mut checksums = 0;
        for (folder, count) in self.folders.iter_mut().zip(counts) {
            let mut left = folder.size()?;
            folder.parts.clear();
            // The last one gets the rest.
            for _ in 1..count {
                let size = match has_sizes {
                    true => list.number()?,
                    false => return Err(damaged()),
                };
                left = left.checked_sub(size).ok_or_else(damaged)?;
                folder.parts.push(size);
            }
            if count > 0 {
                folder.parts.push(left);
            }
            if count != 1 || !folder.has_checksum {
                checksums += folder.parts.len();
            }
        }
        if has_sizes {
            kind = list.byte()?;
        }
        if kind == CHECKSUMS {
            list.checksums(checksums)?;
            kind = list.byte()?;
        }
        (kind == END).then_some(()).ok_or_else(damaged)
    }
}

impl<'a> Folder<'a> {
    /// The most that 7-Zip allows, too.
    const MOST_CODERS: u64 = 32;

    fn read(list: &mut List<'a>, first_packed: usize) -> Result<Self, Error> {
        let count = list.number()?;
        if count == 0 || count > Self::MOST_CODERS {
            return Err(damaged());
        }
        let mut coders = Vec::new();
        let mut inputs = 0;
        for _ in 0..count {
            let flags = list.byte()?;
            let id = list.take((flags & 0xf).into())?;
            let (own, outputs) = match flags & 0x10 {
                0 => (1, 1),
                _ => (list.number()?, list.number()?),
            };
            if own > Self::MOST_CODERS || outputs != 1 || flags & 0x80 != 0 {
                return Err(damaged());
            }
            let options = match flags & 0x20 {
                0 => &[],
                _ => {
                    let size = list.count()?;
                    list.take(size)?
                }
            };
            coders.push(Coder {
                id,
                options,
                first_input: inputs,
                inputs: own as usize,
            });
            inputs += own as usize;
        }
        let index = |list: &mut List<'a>| {
            let index = list.number()?;
            usize::try_from(index).map_err(|_| damaged())
        };
        let mut links = Vec::new();
        for _ in 1..count {
            links.push((index(list)?, index(list)?));
        }
        let mut packed = Vec::new();
        match inputs.checked_sub(links.len()).ok_or_else(damaged)? {
            1 => packed.extend((0..inputs).find(|input| links.iter().all(|(to, _)| to != input))),
            count => {
                for _ in 0..count {
                    packed.push(index(list)?);
                }
            }
        }
        Ok(Self {
            coders,
            links,
            packed,
            first_packed,
            sizes: Vec::new(),
            has_checksum: false,
            parts: Vec::new(),
        })
    }

    /// The coder from which the files come, as no other one needs its output.
    fn last(&self) -> Result<usize, Error> {
        let mut all = 0..self.coders.len();
        let last = all.find(|coder| self.links.iter().all(|(_, from)| from != coder));
        last.ok_or_else(damaged)
    }

    fn size(&self) -> Result<u64, Error> {
        let size = self.sizes.get(self.last()?);
        size.copied().ok_or_else(damaged)
    }

    fn open<'b>(
        &'b self,
        data: &'b RefCell<Box<dyn Seekable>>,
        streams: &Streams<'_>,
    ) -> Result<Box<dyn Read + 'b>, Error> {
        let mut memory = MOST_MEMORY;
        let mut left = self.coders.len();
        self.output(self.last()?, data, streams, &mut left, &mut memory)
    }

    /// Opens what comes out of a coder. `left` is how many there can be before it, or they
    /// would lead in a circle.
    fn output<'b>(
        &'b self,
        index: usize,
        data: &'b RefCell<Box<dyn Seekable>>,
        streams: &Streams<'_>,
        left: &mut usize,
        memory: &mut u64,
    ) -> Result<Box<dyn Read + 'b>, Error> {
        *left = left.checked_sub(1).ok_or_else(damaged)?;
        let coder = self.coders.get(index).ok_or_else(damaged)?;
        let size = *self.sizes.get(index).ok_or_else(damaged)?;
        let mut inputs = Vec::new();
        for input in (coder.first_input..).take(coder.inputs) {
            if let Some((_, from)) = self.links.iter().find(|(to, _)| *to == input) {
                inputs.push(self.output(*from, data, streams, left, memory)?);
                continue;
            }
            let place = self.packed.iter().position(|packed| *packed == input);
            let place = self.first_packed + place.ok_or_else(damaged)?;
            let size = *streams.packed.get(place).ok_or_else(damaged)?;
            let before = streams.packed[..place].iter();
            let at = before.fold(streams.at.saturating_add(32), |at, size| {
                at.saturating_add(*size)
            });
            let part = Part {
                data,
                at,
                left: size,
            };
            inputs.push(Box::new(BufReader::with_capacity(1 << 16, part)));
        }
        if coder.id == [3, 3, 1, 0x1b] && inputs.len() == 4 {
            return Ok(Box::new(Bcj2Reader::new(inputs, size)));
        }
        let (Some(input), true) = (inputs.pop(), inputs.is_empty()) else {
            return Err(damaged());
        };
        let mut options = List(coder.options);
        // The computer may not have more than this. Nobody needs more than there is.
        let mut window = |wanted: u32| {
            let size = u64::from(wanted).min(size);
            *memory = memory.checked_sub(size).ok_or(Error::Unopened)?;
            Ok::<_, Error>(size as u32)
        };
        Ok(match coder.id {
            [0] => input,
            [0x21] => {
                let size = match u32::from(options.byte()?) {
                    bits @ 0..40 => (2 | bits & 1) << (bits / 2 + 11),
                    _ => u32::MAX,
                };
                Box::new(Lzma2Reader::new(input, window(size)?, None))
            }
            [3, 1, 1] => {
                let settings: [u8; 5] = *options.0.first_chunk().ok_or_else(damaged)?;
                let [_, wanted @ ..] = settings;
                lzma(
                    input,
                    settings,
                    Some(size),
                    window(u32::from_le_bytes(wanted))?,
                )?
            }
            [3] => Box::new(DeltaReader::new(input, usize::from(options.byte()?) + 1)),
            [4] | [3, 3, 1, 3] => Box::new(BcjReader::new_x86(input, 0)),
            [7] | [3, 3, 5, 1] => Box::new(BcjReader::new_arm(input, 0)),
            [8] | [3, 3, 7, 1] => Box::new(BcjReader::new_arm_thumb(input, 0)),
            [10] => Box::new(BcjReader::new_arm64(input, 0)),
            [4, 1, 8] => Compression::Deflate.unpack(BufReader::new(input)),
            [4, 2, 2] => Compression::Bzip2.unpack(BufReader::new(input)),
            [4, 0xf7, 0x11, 1] => Compression::Zstd.unpack(BufReader::new(input)),
            _ => return Err(Error::Unopened),
        })
    }
}

/// A part of the archive. Several of them can be read at the same time.
struct Part<'a> {
    data: &'a RefCell<Box<dyn Seekable>>,
    at: u64,
    left: u64,
}

impl Read for Part<'_> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let most = self.left.min(buffer.len() as u64) as usize;
        let mut data = self.data.try_borrow_mut().map_err(io::Error::other)?;
        data.seek(SeekFrom::Start(self.at))?;
        let count = data.read(&mut buffer[..most])?;
        self.at += count as u64;
        self.left -= count as u64;
        Ok(count)
    }
}

/// What is left of a list.
struct List<'a>(&'a [u8]);

impl<'a> List<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let (taken, rest) = self.0.split_at_checked(count).ok_or_else(damaged)?;
        self.0 = rest;
        Ok(taken)
    }

    fn byte(&mut self) -> Result<u8, Error> {
        self.take(1).map(|taken| taken[0])
    }

    fn u32(&mut self) -> Result<u32, Error> {
        let bytes = self.take(4)?.first_chunk().ok_or_else(damaged)?;
        Ok(u32::from_le_bytes(*bytes))
    }

    fn u64(&mut self) -> Result<u64, Error> {
        let bytes = self.take(8)?.first_chunk().ok_or_else(damaged)?;
        Ok(u64::from_le_bytes(*bytes))
    }

    fn expect(&mut self, kind: u8) -> Result<(), Error> {
        let found = self.byte()?;
        (found == kind).then_some(()).ok_or_else(damaged)
    }

    /// Lists could also be packed on their own, which no program does.
    fn only_here(&mut self) -> Result<(), Error> {
        self.expect(0)
    }

    /// The first byte begins with as many ones as there are more bytes. The rest of it is
    /// the highest part.
    fn number(&mut self) -> Result<u64, Error> {
        let first = self.byte()?;
        let more = first.leading_ones();
        let mut bytes = [0; 8];
        bytes[..more as usize].copy_from_slice(self.take(more as usize)?);
        let high = u64::from(first) & 0x7f_u64.checked_shr(more).unwrap_or(0);
        Ok(u64::from_le_bytes(bytes) | high.checked_shl(8 * more).unwrap_or(0))
    }

    /// Of something that needs at least one byte each.
    fn count(&mut self) -> Result<usize, Error> {
        let count = self.number()?;
        let count = usize::try_from(count).ok();
        let count = count.filter(|count| *count <= self.0.len());
        count.ok_or_else(damaged)
    }

    fn numbers(&mut self, count: usize) -> Result<Vec<u64>, Error> {
        (0..count).map(|_| self.number()).collect()
    }

    fn bits(&mut self, count: usize) -> Result<Vec<bool>, Error> {
        let bytes = self.take(count.div_ceil(8))?;
        let bit = |n: usize| bytes[n / 8] << (n % 8) & 0x80 != 0;
        Ok((0..count).map(bit).collect())
    }

    /// For which of them there is a value.
    fn known(&mut self, count: usize) -> Result<Vec<bool>, Error> {
        match self.byte()? {
            0 => self.bits(count),
            _ => Ok(vec![true; count]),
        }
    }

    fn checksums(&mut self, count: usize) -> Result<Vec<bool>, Error> {
        let known = self.known(count)?;
        let count = known.iter().filter(|known| **known).count();
        self.take(4 * count)?;
        Ok(known)
    }

    /// Something with a kind and a size, or `None` at the end.
    fn property(&mut self) -> Result<Option<(u8, List<'a>)>, Error> {
        let kind = self.byte()?;
        if kind == END {
            return Ok(None);
        }
        let size = self.count()?;
        Ok(Some((kind, List(self.take(size)?))))
    }
}
