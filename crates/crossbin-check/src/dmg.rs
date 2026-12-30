// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Reads disk images of macOS. A `.dmg` file consists of compressed parts of a disk, and
//! lists at the end which part belongs where. Others have described the format in
//! <https://newosxbook.com/DMG.html>.

use std::io::{Read, Seek, SeekFrom};

use memchr::memmem;

use crate::{
    Error, apfs,
    archive::{Budget, Compression, Visit},
    hfs,
};

/// Real images have parts of one megabyte.
const LARGEST_PART: u64 = 1 << 24;
/// The list of an image with 10 gigabytes needs about one megabyte.
const LONGEST_LIST: u64 = 1 << 26;
const SECTOR: u64 = 512;

pub(crate) fn damaged(what: &str) -> Error {
    Error::Malformed(format!("disk image: {what}"))
}

pub(crate) fn each_file(
    image: impl Read + Seek,
    budget: &Budget,
    visit: Visit<'_>,
) -> Result<(), Error> {
    let mut disk = Disk {
        image,
        budget,
        parts: Vec::new(),
        unpacked: None,
    };
    let mut is_known = false;
    for partition in disk.partitions()? {
        disk.parts = partition;
        disk.unpacked = None;
        let listing = match hfs::list(&mut disk)? {
            None => apfs::list(&mut disk)?,
            found => found,
        };
        if let Some(listing) = listing {
            listing.each_file(&mut disk, visit)?;
            is_known = true;
        }
    }
    is_known.then_some(()).ok_or(Error::Unopened)
}

/// One partition of the disk.
pub(crate) struct Disk<'a, R> {
    image: R,
    pub budget: &'a Budget,
    /// In the order of their place on the disk.
    parts: Vec<Part>,
    /// The number of the last part that was needed, and its content.
    unpacked: Option<(usize, Vec<u8>)>,
}

struct Part {
    /// The place on the disk.
    start: u64,
    size: u64,
    kind: Kind,
    /// The place in the image.
    place: u64,
    packed_size: u64,
}

#[derive(Clone, Copy)]
enum Kind {
    /// Nothing but zeros.
    Empty,
    Plain,
    Packed(Packed),
    /// With a compression that Crossbin does not know.
    Unknown,
}

#[derive(Clone, Copy)]
enum Packed {
    Lzfse,
    Other(Compression),
}

impl Packed {
    /// Returns at most `size` bytes.
    fn unpack(self, data: &[u8], size: u64) -> Result<Vec<u8>, Error> {
        let mut content = Vec::new();
        match self {
            Self::Lzfse => {
                content.resize(size as usize, 0);
                let result = ferrosys_lzfse::decompress_lzfse(data, &mut content);
                let result = result.map_err(|e| damaged(&e.to_string()))?;
                content.truncate(result.produced);
            }
            Self::Other(compression) => {
                let mut data = compression.unpack(data).take(size);
                data.read_to_end(&mut content)?;
            }
        }
        Ok(content)
    }
}

impl<R: Read + Seek> Disk<'_, R> {
    /// Fills the buffer with what is at this place of the partition.
    pub fn read(&mut self, mut place: u64, mut buffer: &mut [u8]) -> Result<(), Error> {
        // Empty parts give much without unpacking anything.
        self.budget.spend(buffer.len())?;
        while !buffer.is_empty() {
            let next = self.parts.partition_point(|part| part.start <= place);
            let number = next.checked_sub(1);
            let part = number.and_then(|number| Some((number, self.parts.get(number)?)));
            let part = part.filter(|(_, part)| place - part.start < part.size);
            let (number, part) = part.ok_or_else(|| damaged("a place is outside of it"))?;
            let offset = place - part.start;
            let count = (part.size - offset).min(buffer.len() as u64);
            let (now, later) = buffer.split_at_mut(count as usize);
            match part.kind {
                Kind::Empty => now.fill(0),
                Kind::Plain => {
                    let place = part.place.saturating_add(offset);
                    self.image.seek(SeekFrom::Start(place))?;
                    self.image.read_exact(now)?;
                }
                Kind::Packed(how) => {
                    let content = self.unpack(number, how)?;
                    let content = content.get(offset as usize..).unwrap_or_default();
                    let content = content.get(..now.len());
                    now.copy_from_slice(content.ok_or_else(|| damaged("a part is too short"))?);
                }
                Kind::Unknown => return Err(Error::Unopened),
            }
            place += count;
            buffer = later;
        }
        Ok(())
    }

    fn unpack(&mut self, number: usize, how: Packed) -> Result<&[u8], Error> {
        let is_there = matches!(&self.unpacked, Some((last, _)) if *last == number);
        if !is_there {
            let part = &self.parts[number];
            if part.size.max(part.packed_size) > LARGEST_PART {
                return Err(damaged("a part is too large"));
            }
            self.image.seek(SeekFrom::Start(part.place))?;
            let mut packed = Vec::new();
            (&mut self.image)
                .take(part.packed_size)
                .read_to_end(&mut packed)?;
            let content = how.unpack(&packed, part.size)?;
            self.budget.spend(content.len())?;
            self.unpacked = Some((number, content));
        }
        let content = self.unpacked.as_ref();
        Ok(content.map_or(&[], |(_, content)| content))
    }

    /// The parts of each partition.
    fn partitions(&mut self) -> Result<Vec<Vec<Part>>, Error> {
        let size = self.image.seek(SeekFrom::End(0))?;
        let mut trailer = [0; 512];
        // Without it, the image is encrypted, or a kind that is not made for downloads.
        let place = size
            .checked_sub(trailer.len() as u64)
            .ok_or(Error::Unopened)?;
        self.image.seek(SeekFrom::Start(place))?;
        self.image.read_exact(&mut trailer)?;
        if !trailer.starts_with(b"koly") {
            return Err(Error::Unopened);
        }
        let start = u64_at(&trailer, 24)?;
        let (list, length) = (u64_at(&trailer, 216)?, u64_at(&trailer, 224)?);
        if length > LONGEST_LIST {
            return Err(damaged("the list of its parts is too long"));
        }
        self.image.seek(SeekFrom::Start(list))?;
        let mut xml = Vec::new();
        (&mut self.image).take(length).read_to_end(&mut xml)?;
        self.budget.spend(xml.len())?;

        let mut partitions = Vec::new();
        let mut rest = &xml[..];
        while let Some(begin) = memmem::find(rest, b"<data>") {
            rest = &rest[begin + b"<data>".len()..];
            let end = memmem::find(rest, b"</data>").unwrap_or(rest.len());
            let table = base64(&rest[..end]);
            // There are others, for example for the licence.
            if table.starts_with(b"mish") {
                partitions.push(read_parts(&table, start)?);
            }
            rest = &rest[end..];
        }
        Ok(partitions)
    }
}

/// `start` is where the first byte of all parts is.
fn read_parts(table: &[u8], start: u64) -> Result<Vec<Part>, Error> {
    let start = start.saturating_add(u64_at(table, 24)?);
    let number = u32_at(table, 200)? as usize;
    let entries = table.get(204..).unwrap_or_default();
    let mut parts = Vec::new();
    for entry in entries.as_chunks::<40>().0.iter().take(number) {
        let kind = match u32_at(entry, 0)? {
            0 | 2 => Kind::Empty,
            1 => Kind::Plain,
            0x8000_0005 => Kind::Packed(Packed::Other(Compression::Zlib)),
            0x8000_0006 => Kind::Packed(Packed::Other(Compression::Bzip2)),
            0x8000_0007 => Kind::Packed(Packed::Lzfse),
            0x8000_0008 => Kind::Packed(Packed::Other(Compression::Xz)),
            // Comments and the end.
            0x7fff_fffe | 0xffff_ffff => continue,
            _ => Kind::Unknown,
        };
        let size = |at| Ok::<_, Error>(u64_at(entry, at)?.saturating_mul(SECTOR));
        parts.push(Part {
            start: size(8)?,
            size: size(16)?,
            kind,
            place: start.saturating_add(u64_at(entry, 24)?),
            packed_size: u64_at(entry, 32)?,
        });
    }
    parts.sort_by_key(|part| part.start);
    Ok(parts)
}

/// Ends at the first character that does not belong there.
fn base64(text: &[u8]) -> Vec<u8> {
    let mut found = Vec::with_capacity(text.len() / 4 * 3);
    let (mut bits, mut count) = (0_u32, 0);
    for byte in text.iter().filter(|byte| !byte.is_ascii_whitespace()) {
        let value = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => break,
        };
        bits = bits << 6 | u32::from(value);
        count += 6;
        if count >= 8 {
            count -= 8;
            found.push((bits >> count) as u8);
        }
    }
    found
}

pub(crate) fn u16_at(data: &[u8], at: usize) -> Result<u16, Error> {
    bytes_at(data, at).map(u16::from_be_bytes)
}

pub(crate) fn u32_at(data: &[u8], at: usize) -> Result<u32, Error> {
    bytes_at(data, at).map(u32::from_be_bytes)
}

pub(crate) fn u64_at(data: &[u8], at: usize) -> Result<u64, Error> {
    bytes_at(data, at).map(u64::from_be_bytes)
}

fn bytes_at<const N: usize>(data: &[u8], at: usize) -> Result<[u8; N], Error> {
    let bytes = data.get(at..).and_then(|rest| rest.first_chunk());
    bytes
        .copied()
        .ok_or_else(|| damaged("a table is too short"))
}
