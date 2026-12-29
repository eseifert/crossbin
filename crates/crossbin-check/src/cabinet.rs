// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Unpacks cabinets, in which installers for Windows have their files. The format is
//! described in [MS-CAB].
//!
//! [MS-CAB]: https://learn.microsoft.com/en-us/openspecs/exchange_server_protocols/ms-cab/

use std::io::{self, BufRead, BufReader, Cursor, Read};

use lzxd::{Lzxd, WindowSize};
use miniz_oxide::inflate::{
    TINFLStatus,
    core::{
        DecompressorOxide, decompress, inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
    },
};

use crate::{
    Error,
    archive::{Budget, LARGEST_IN_MEMORY},
};

/// The most that a block unpacks to. Later blocks refer to so much before them.
const BLOCK: usize = 1 << 15;

const LZX: u16 = 3;

struct Folder {
    start: u64,
    blocks: u16,
    method: u16,
}

struct File {
    folder: u16,
    start: u64,
    size: u64,
    name: Vec<u8>,
}

/// Calls `visit` with the name of each file and its content. Leaves out those that are
/// partly in another cabinet.
pub(crate) fn each_file(
    data: impl Read,
    budget: &Budget,
    visit: &mut dyn FnMut(&[u8], &mut dyn Read),
) -> Result<(), Error> {
    let mut data = Counted {
        data: BufReader::with_capacity(1 << 16, data),
        at: 0,
    };
    let header: [u8; 36] = data.array()?;
    if !header.starts_with(b"MSCF") {
        return Err(damaged());
    }
    let half = |at: usize| u16::from_le_bytes([header[at], header[at + 1]]);
    let files_at = u32::from_le_bytes([header[16], header[17], header[18], header[19]]);
    let (folders, files, flags) = (half(26), half(28), half(30));
    // Some tools leave room for signatures.
    let (mut in_folder, mut in_block) = (0, 0);
    if flags & 4 != 0 {
        let sizes: [u8; 4] = data.array()?;
        data.skip(u16::from_le_bytes([sizes[0], sizes[1]]).into())?;
        (in_folder, in_block) = (sizes[2], sizes[3]);
    }
    // The names of the cabinet before this one and its disk, and of the one after it.
    for _ in 0..2 * (flags & 3).count_ones() {
        data.name()?;
    }
    let mut all_folders = Vec::new();
    for _ in 0..folders {
        let folder: [u8; 8] = data.array()?;
        data.skip(in_folder.into())?;
        all_folders.push(Folder {
            start: u32::from_le_bytes([folder[0], folder[1], folder[2], folder[3]]).into(),
            blocks: u16::from_le_bytes([folder[4], folder[5]]),
            method: u16::from_le_bytes([folder[6], folder[7]]),
        });
    }
    data.skip_to(files_at.into())?;
    let mut all_files = Vec::new();
    for _ in 0..files {
        let file: [u8; 16] = data.array()?;
        all_files.push(File {
            size: u32::from_le_bytes([file[0], file[1], file[2], file[3]]).into(),
            start: u32::from_le_bytes([file[4], file[5], file[6], file[7]]).into(),
            folder: u16::from_le_bytes([file[8], file[9]]),
            name: data.name()?,
        });
    }
    // Empty ones first, as they begin where the next one does.
    all_files.sort_by_key(|file| (file.folder, file.start, file.size));

    let mut left = all_files.as_slice();
    for (number, folder) in (0..).zip(&all_folders) {
        let count = left.partition_point(|file| file.folder <= number);
        let (own, others) = left.split_at(count);
        left = others;
        if own.is_empty() {
            continue;
        }
        data.skip_to(folder.start)?;
        if folder.method & 0xf == LZX {
            // The decoder clears its window first, which takes time even if nothing is in
            // the folder.
            budget.spend(1 << (folder.method >> 8).min(21))?;
        }
        let mut content = Counted {
            data: budget.meter(Blocks::new(&mut data, folder, in_block)?),
            at: 0,
        };
        // Files with the same content are often there only once.
        for same in own.chunk_by(|a, b| (a.start, a.size) == (b.start, b.size)) {
            let Some(first) = same.first() else {
                continue;
            };
            content.skip_to(first.start)?;
            let mut part = (&mut content).take(first.size);
            if let [file] = same {
                budget.file()?;
                visit(&file.name, &mut part);
            } else {
                let mut bytes = Vec::new();
                part.take(LARGEST_IN_MEMORY).read_to_end(&mut bytes)?;
                for file in same {
                    budget.file()?;
                    visit(&file.name, &mut budget.meter(Cursor::new(&bytes)));
                    budget.check()?;
                }
            }
            budget.check()?;
        }
    }
    Ok(())
}

/// Knows how much was read, as cabinets tell the places of things.
struct Counted<R> {
    data: R,
    at: u64,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.data.read(buffer)?;
        self.at += count as u64;
        Ok(count)
    }
}

impl<R: Read> Counted<R> {
    fn array<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let mut bytes = [0; N];
        self.read_exact(&mut bytes).map_err(|_| damaged())?;
        Ok(bytes)
    }

    fn skip(&mut self, count: u64) -> Result<(), Error> {
        let skipped = io::copy(&mut self.take(count), &mut io::sink())?;
        (skipped == count).then_some(()).ok_or_else(damaged)
    }

    fn skip_to(&mut self, place: u64) -> Result<(), Error> {
        self.skip(place.checked_sub(self.at).ok_or_else(damaged)?)
    }
}

impl<R: BufRead> Counted<R> {
    fn name(&mut self) -> Result<Vec<u8>, Error> {
        let mut name = Vec::new();
        let count = (&mut self.data).take(256).read_until(0, &mut name)?;
        self.at += count as u64;
        name.pop_if(|last| *last == 0).ok_or_else(damaged)?;
        Ok(name)
    }
}

/// The unpacked content of a folder.
struct Blocks<'a, R> {
    data: &'a mut Counted<R>,
    left: u16,
    /// Bytes between the header of a block and its content.
    reserved: u8,
    method: Method,
    block: Vec<u8>,
    at: usize,
}

enum Method {
    Stored,
    /// The state, and what was unpacked before.
    Zip(Box<DecompressorOxide>, Vec<u8>),
    Lzx(Box<Lzxd>),
}

impl<'a, R: Read> Blocks<'a, R> {
    fn new(data: &'a mut Counted<R>, folder: &Folder, reserved: u8) -> Result<Self, Error> {
        let method = match (folder.method & 0xf, folder.method >> 8) {
            (0, _) => Method::Stored,
            (1, _) => Method::Zip(Box::default(), Vec::new()),
            (LZX, window) => Method::Lzx(Box::new(Lzxd::new(match window {
                15 => WindowSize::KB32,
                16 => WindowSize::KB64,
                17 => WindowSize::KB128,
                18 => WindowSize::KB256,
                19 => WindowSize::KB512,
                20 => WindowSize::MB1,
                21 => WindowSize::MB2,
                _ => return Err(damaged()),
            }))),
            _ => return Err(Error::Unopened),
        };
        Ok(Self {
            data,
            left: folder.blocks,
            reserved,
            method,
            block: Vec::new(),
            at: 0,
        })
    }

    fn next(&mut self) -> Result<(), Error> {
        self.left -= 1;
        let header: [u8; 8] = self.data.array()?;
        self.data.skip(self.reserved.into())?;
        let packed = u16::from_le_bytes([header[4], header[5]]);
        let size = usize::from(u16::from_le_bytes([header[6], header[7]]));
        if size > BLOCK {
            return Err(damaged());
        }
        let mut input = vec![0; packed.into()];
        self.data.read_exact(&mut input).map_err(|_| damaged())?;
        self.at = 0;
        match &mut self.method {
            Method::Stored => self.block = input,
            Method::Zip(state, before) => {
                let input = input.strip_prefix(b"CK").ok_or_else(damaged)?;
                let start = before.len();
                before.resize(start + size, 0);
                state.init();
                let flags = TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF;
                let (status, _, count) = decompress(state, input, before, start, flags);
                if status != TINFLStatus::Done || count != size {
                    return Err(damaged());
                }
                self.block.clear();
                self.block.extend(&before[start..]);
                before.drain(..before.len().saturating_sub(BLOCK));
            }
            Method::Lzx(state) => {
                let block = state.decompress_next(&input, size);
                self.block.clear();
                self.block.extend(block.map_err(|_| damaged())?);
            }
        }
        if self.block.len() != size {
            return Err(damaged());
        }
        Ok(())
    }
}

impl<R: Read> Read for Blocks<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        while self.at == self.block.len() {
            if self.left == 0 {
                return Ok(0);
            }
            self.next().map_err(io::Error::other)?;
        }
        let count = (&self.block[self.at..]).read(buffer)?;
        self.at += count;
        Ok(count)
    }
}

fn damaged() -> Error {
    Error::Malformed("the cabinet inside is damaged".into())
}
