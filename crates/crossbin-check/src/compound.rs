// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Reads compound files, which contain several streams of data under one name each. The
//! format is described in [MS-CFB].
//!
//! [MS-CFB]: https://learn.microsoft.com/en-us/openspecs/windows_protocols/ms-cfb/
//!
//! All numbers in a file may be wrong on purpose. So each stream ends after the length
//! that it claims, which must not be more than that of the file.

use std::{
    collections::HashMap,
    io::{self, Cursor, Read, Seek, SeekFrom},
    mem,
};

use crate::{Error, archive::LARGEST_IN_MEMORY};

const MAGIC: &[u8] = b"\xd0\xcf\x11\xe0\xa1\xb1\x1a\xe1";
/// The largest number of a sector. Those above it mark the end and other things.
const LAST_SECTOR: u32 = 0xffff_fffa;
/// Streams below this size are in a stream of their own, in smaller sectors.
const SMALL: u64 = 1 << 12;
const SMALL_SECTOR: u64 = 1 << 6;

pub(crate) struct Compound<R> {
    data: R,
    length: u64,
    sector: u64,
    /// The next sector of each one.
    next: Vec<u32>,
    next_small: Vec<u32>,
    small: Vec<u8>,
    streams: HashMap<Vec<u16>, Stream>,
}

pub(crate) struct Stream {
    start: u32,
    size: u64,
}

impl<R: Read + Seek> Compound<R> {
    /// Fails with [`Error::Unopened`] for any other kind of file.
    pub fn open(mut data: R) -> Result<Self, Error> {
        let length = data.seek(SeekFrom::End(0))?;
        let mut header = [0; 512];
        data.seek(SeekFrom::Start(0))?;
        data.read_exact(&mut header).map_err(|_| Error::Unopened)?;
        let sector = match header[30] {
            9 => 1 << 9,
            12 => 1 << 12,
            _ => return Err(Error::Unopened),
        };
        if !header.starts_with(MAGIC) {
            return Err(Error::Unopened);
        }
        let mut file = Self {
            data,
            length,
            sector,
            next: Vec::new(),
            next_small: Vec::new(),
            small: Vec::new(),
            streams: HashMap::new(),
        };
        let header = numbers(&header);
        let field = |at: usize| header.get(at / 4).copied().unwrap_or(u32::MAX);

        // The header has the places of the first parts of the table, and the others are
        // in a list.
        let mut parts = header.get(19..).unwrap_or_default().to_vec();
        let mut list = field(68);
        while list < LAST_SECTOR {
            let mut more = numbers(&file.sector_at(list)?);
            list = more.pop().unwrap_or(u32::MAX);
            parts.extend(more);
            // Each part tells about as many sectors as it has numbers.
            if parts.len() as u64 > length / sector / (sector / 4) + 2048 {
                return Err(damaged());
            }
        }
        for part in parts.into_iter().filter(|part| *part < LAST_SECTOR) {
            let part = file.sector_at(part)?;
            file.next.extend(numbers(&part));
        }

        let directory = file.whole_chain(field(48))?;
        file.next_small = numbers(&file.whole_chain(field(60))?);
        let (entries, _) = directory.as_chunks::<128>();
        let stream = |entry: &[u8]| {
            let fields = numbers(entry);
            let field = |at: usize| fields.get(at / 4).copied().unwrap_or_default();
            // Old writers leave anything in the upper half.
            let high = if sector == 512 { 0 } else { field(124) };
            Stream {
                start: field(116),
                size: u64::from(high) << 32 | u64::from(field(120)),
            }
        };
        let root = entries.first().ok_or_else(damaged)?;
        file.small = file.whole_chain(stream(root).start)?;
        // The entries of each directory are a tree. Those of the others inside, such as
        // translations of an installer, have the same names again.
        let link = |entry: &[u8], at: usize| numbers(entry).get(at / 4).copied();
        let mut left = Vec::from_iter(link(root, 76));
        let mut seen = vec![false; entries.len()];
        while let Some(index) = left.pop() {
            let index = index as usize;
            let (Some(entry), Some(seen)) = (entries.get(index), seen.get_mut(index)) else {
                continue;
            };
            if mem::replace(seen, true) {
                return Err(damaged());
            }
            left.extend(link(entry, 68));
            left.extend(link(entry, 72));
            if entry[66] == 2 {
                let (units, _) = entry.as_chunks();
                let units = units.iter().take(32).copied().map(u16::from_le_bytes);
                let name = units.take_while(|unit| *unit != 0).collect();
                file.streams.insert(name, stream(entry));
            }
        }
        Ok(file)
    }

    fn sector_at(&mut self, number: u32) -> Result<Vec<u8>, Error> {
        let mut sector = vec![0; self.sector as usize];
        let start = (u64::from(number) + 1) * self.sector;
        self.data.seek(SeekFrom::Start(start))?;
        self.data.read_exact(&mut sector).map_err(|_| damaged())?;
        Ok(sector)
    }

    /// For what has no length in the file.
    fn whole_chain(&mut self, start: u32) -> Result<Vec<u8>, Error> {
        let mut data = Vec::new();
        let mut sector = start;
        while sector < LAST_SECTOR {
            data.extend(self.sector_at(sector)?);
            if data.len() as u64 > self.length.min(LARGEST_IN_MEMORY) {
                return Err(damaged());
            }
            sector = *self.next.get(sector as usize).ok_or_else(damaged)?;
        }
        Ok(data)
    }

    /// Finds a stream, but only once, so that nothing can ask for it again and again.
    pub fn take(&mut self, name: &[u16]) -> Option<Stream> {
        self.streams.remove(name)
    }

    pub fn read<'a>(&'a mut self, stream: &Stream) -> Result<Box<dyn Read + 'a>, Error> {
        if stream.size > self.length {
            return Err(damaged());
        }
        if stream.size < SMALL {
            let mut data = Vec::new();
            let mut sector = stream.start;
            while (data.len() as u64) < stream.size {
                let start = sector as usize * SMALL_SECTOR as usize;
                let part = self.small.get(start..start + SMALL_SECTOR as usize);
                data.extend(part.ok_or_else(damaged)?);
                sector = *self.next_small.get(sector as usize).ok_or_else(damaged)?;
            }
            data.truncate(stream.size as usize);
            return Ok(Box::new(Cursor::new(data)));
        }
        Ok(Box::new(Chain {
            sector: stream.start,
            left: stream.size,
            run: 0,
            file: self,
        }))
    }

    pub fn read_all(&mut self, stream: &Stream) -> Result<Vec<u8>, Error> {
        if stream.size > LARGEST_IN_MEMORY {
            return Err(Error::Unopened);
        }
        let mut data = Vec::new();
        self.read(stream)?.read_to_end(&mut data)?;
        Ok(data)
    }
}

/// The content of a stream.
struct Chain<'a, R> {
    file: &'a mut Compound<R>,
    /// The next one that is not part of the run.
    sector: u32,
    left: u64,
    /// So many bytes follow in the file without a gap.
    run: u64,
}

impl<R: Read + Seek> Read for Chain<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 {
            return Ok(0);
        }
        if self.run == 0 {
            let start = (u64::from(self.sector) + 1) * self.file.sector;
            while self.run < self.left {
                let number = self.sector;
                let next = self.file.next.get(number as usize);
                self.sector = *next.ok_or_else(|| io::Error::other(damaged()))?;
                self.run += self.file.sector;
                if self.sector != number + 1 {
                    break;
                }
            }
            self.file.data.seek(SeekFrom::Start(start))?;
        }
        let most = self.run.min(self.left).min(buffer.len() as u64) as usize;
        let count = self.file.data.read(&mut buffer[..most])?;
        if count == 0 && most > 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.run -= count as u64;
        self.left -= count as u64;
        Ok(count)
    }
}

fn numbers(data: &[u8]) -> Vec<u32> {
    let (numbers, _) = data.as_chunks();
    numbers.iter().copied().map(u32::from_le_bytes).collect()
}

fn damaged() -> Error {
    Error::Malformed("the compound file is damaged".into())
}
