// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Reads large programs without their machine code, which nothing here looks at. It is
//! often more than half of the file.
//!
//! In its place are zeros. The system hands out new memory like this, and needs none for
//! the parts that nobody writes to.

use std::{
    io::{self, Read},
    ops::Range,
};

use object::{
    Endianness, FileKind, LittleEndian as LE, elf, pe,
    read::{elf::FileHeader, elf::ProgramHeader, pe::ImageNtHeaders},
};

/// The headers are within so many bytes.
const HEAD: usize = 1 << 16;
/// It is not worth it for less code.
const SMALLEST: usize = 1 << 20;
/// A damaged file can claim any size.
const LARGEST: usize = 1 << 30;

/// Reads the rest of a program that begins with `bytes`, but not more than `largest`
/// altogether.
pub(crate) fn read_rest(bytes: &mut Vec<u8>, data: &mut dyn Read, largest: u64) -> io::Result<()> {
    let left = |at: usize| largest.saturating_sub(at as u64);
    let head = HEAD.saturating_sub(bytes.len()) as u64;
    data.take(head.min(left(bytes.len()))).read_to_end(bytes)?;
    let image = Image::of(bytes).unwrap_or_default();
    if !image.code.is_empty() && image.size as u64 <= largest {
        let mut all = vec![0; image.size];
        let mut at = bytes.len();
        all[..at].copy_from_slice(bytes);
        // If the file ends too early, the rest of this reads nothing.
        for code in image.code {
            let mut before = data.take((code.start - at) as u64);
            at += io::copy(&mut before, &mut &mut all[at..code.start])? as usize;
            at += io::copy(&mut data.take(code.len() as u64), &mut io::sink())? as usize;
        }
        all.truncate(at);
        *bytes = all;
    }
    append(bytes, &mut data.take(left(bytes.len())))
}

/// Like `read_to_end`, which can fill all memory that it reserves with zeros, up to the
/// size of the file once more.
fn append(bytes: &mut Vec<u8>, data: &mut dyn Read) -> io::Result<()> {
    let mut block = [0; 1 << 14];
    loop {
        match data.read(&mut block) {
            Ok(0) => return Ok(()),
            Ok(count) => bytes.extend_from_slice(&block[..count]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

#[derive(Default)]
struct Image {
    /// Parts that contain only code, behind the head.
    code: Vec<Range<usize>>,
    /// So much of the file belongs to the program itself. An archive may follow.
    size: usize,
}

impl Image {
    fn of(head: &[u8]) -> Option<Self> {
        match FileKind::parse(head).ok()? {
            FileKind::Pe32 => Self::of_windows::<pe::ImageNtHeaders32>(head),
            FileKind::Pe64 => Self::of_windows::<pe::ImageNtHeaders64>(head),
            FileKind::Elf32 => Self::of_linux::<elf::FileHeader32<Endianness>>(head),
            FileKind::Elf64 => Self::of_linux::<elf::FileHeader64<Endianness>>(head),
            // Signatures for macOS have a checksum of the code.
            _ => None,
        }
    }

    /// Some linkers put everything into one section. Then the header refers to places in
    /// it.
    fn of_windows<Pe: ImageNtHeaders>(head: &[u8]) -> Option<Self> {
        let mut at = pe::ImageDosHeader::parse(head)
            .ok()?
            .nt_headers_offset()
            .into();
        let (header, directories) = Pe::parse(head, &mut at).ok()?;
        let sections = header.sections(head, at).ok()?;
        let parts = sections.iter().map(|section| {
            let flags = section.characteristics.get(LE).0;
            let memory = section.virtual_address.get(LE);
            let length = section.size_of_raw_data.get(LE);
            let is_used = directories.iter().any(|directory| {
                let address = directory.virtual_address.get(LE);
                let end = memory.saturating_add(length.max(section.virtual_size.get(LE)));
                (memory..end).contains(&address) && directory.size.get(LE) > 0
            });
            let kinds = pe::IMAGE_SCN_CNT_CODE.0 | pe::IMAGE_SCN_MEM_EXECUTE.0;
            Part {
                start: section.pointer_to_raw_data.get(LE).into(),
                length: length.into(),
                is_code: flags & (kinds | pe::IMAGE_SCN_MEM_WRITE.0) == kinds && !is_used,
            }
        });
        Self::new(parts)
    }

    /// Only the segments are known here, as the list of sections is at the end. Older
    /// linkers put the names of libraries and functions into the first segment, together
    /// with the code. Newer ones have a segment for the code, which is not the first one.
    /// Static programs in Go also begin with the code, but have no such names, and one
    /// more segment for data that is only read.
    fn of_linux<Elf: FileHeader<Endian = Endianness>>(head: &[u8]) -> Option<Self> {
        let header = Elf::parse(head).ok()?;
        let endian = header.endian().ok()?;
        let segments = header.program_headers(endian, head).ok()?;
        let loaded = || {
            segments
                .iter()
                .filter(|part| part.p_type(endian) == elf::PT_LOAD)
        };
        let mut flags = loaded().map(|part| part.p_flags(endian).0);
        let is_code_first = flags.next()? & elf::PF_X.0 != 0;
        let has_names = segments
            .iter()
            .any(|part| part.p_type(endian) == elf::PT_DYNAMIC);
        if is_code_first && (has_names || !flags.any(|flags| flags == elf::PF_R.0)) {
            return None;
        }
        let parts = loaded().map(|segment| {
            let start = segment.p_offset(endian).into();
            let length = segment.p_filesz(endian).into();
            let is_used = segments.iter().any(|other| {
                let place: u64 = other.p_offset(endian).into();
                let size = other.p_filesz(endian).into();
                other.p_type(endian) != elf::PT_LOAD
                    && size > 0
                    && place.saturating_add(size) > start.max(HEAD as u64)
                    && place < start.saturating_add(length)
            });
            let flags = segment.p_flags(endian).0 & (elf::PF_X.0 | elf::PF_W.0);
            Part {
                start,
                length,
                is_code: flags == elf::PF_X.0 && !is_used,
            }
        });
        Self::new(parts)
    }

    fn new(parts: impl Iterator<Item = Part>) -> Option<Self> {
        let mut image = Self::default();
        for part in parts {
            let start = usize::try_from(part.start).ok()?;
            let end = start.checked_add(part.length.try_into().ok()?)?;
            image.size = image.size.max(end);
            let code = start.max(HEAD)..end;
            if part.is_code && code.len() >= SMALLEST {
                image.code.push(code);
            }
        }
        image.code.sort_by_key(|code| code.start);
        let is_sorted = image.code.is_sorted_by(|a, b| a.end <= b.start);
        (is_sorted && image.size <= LARGEST).then_some(image)
    }
}

struct Part {
    start: u64,
    length: u64,
    is_code: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: usize = 1 << 20;

    /// Without the code, if it is left out.
    fn read(file: &[u8]) -> Vec<u8> {
        let mut data = file;
        let mut bytes = Vec::new();
        (&mut data).take(4).read_to_end(&mut bytes).unwrap();
        read_rest(&mut bytes, &mut data, 1 << 30).unwrap();
        bytes
    }

    /// Whether only this part is left out, also if the file ends too early.
    fn leaves_out(file: &[u8], code: Range<usize>) -> bool {
        let mut expected = file.to_vec();
        expected[code.clone()].fill(0);
        let ends = [code.start - 1, code.start + 9, code.end + 9, file.len()];
        let mut ends = ends.iter().map(|end| file.len().min(*end));
        ends.all(|end| read(&file[..end]) == expected[..end])
    }

    /// Flags, start and size of each segment.
    fn linux(segments: &[(u32, u32, usize, usize)]) -> Vec<u8> {
        let mut file = vec![7; 4 * MB];
        file[..64].fill(0);
        file[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        file[16] = 3;
        file[18] = 62;
        file[20] = 1;
        file[32] = 64;
        file[52] = 64;
        file[54] = 56;
        file[56] = segments.len() as u8;
        for (segment, at) in segments.iter().zip((64..).step_by(56)) {
            let (kind, flags, start, size) = *segment;
            file[at..at + 56].fill(0);
            file[at..at + 4].copy_from_slice(&kind.to_le_bytes());
            file[at + 4..at + 8].copy_from_slice(&flags.to_le_bytes());
            for place in [at + 8, at + 16] {
                file[place..place + 4].copy_from_slice(&(start as u32).to_le_bytes());
            }
            for place in [at + 32, at + 40] {
                file[place..place + 4].copy_from_slice(&(size as u32).to_le_bytes());
            }
        }
        file
    }

    #[test]
    fn leaves_out_code_of_linux_programs() {
        const HEADER: (u32, u32, usize, usize) = (1, 4, 0, MB);
        const CODE: (u32, u32, usize, usize) = (1, 5, MB, 2 * MB);
        const DYNAMIC: (u32, u32, usize, usize) = (2, 6, 3 * MB, 100);
        let file = linux(&[HEADER, CODE, (1, 6, 3 * MB, MB), DYNAMIC]);
        assert!(leaves_out(&file, MB..3 * MB));
        // Everything is in one segment, or in that of the code.
        let file = linux(&[(1, 5, 0, 3 * MB), DYNAMIC]);
        assert_eq!(read(&file), file);
        let file = linux(&[
            (1, 5, 0, 3 * MB),
            (4, 4, HEAD - 50, 100),
            (1, 4, 3 * MB, MB),
        ]);
        assert_eq!(read(&file), file);
        let file = linux(&[HEADER, CODE, (2, 6, 2 * MB, 100)]);
        assert_eq!(read(&file), file);
        // A static program, with a note behind the header. Without data that is only read,
        // that is next to the code.
        let file = linux(&[(4, 4, 4000, 100), (1, 5, 0, 3 * MB), (1, 4, 3 * MB, MB)]);
        assert!(leaves_out(&file, HEAD..3 * MB));
        let file = linux(&[(1, 5, 0, 3 * MB), (1, 6, 3 * MB, MB)]);
        assert_eq!(read(&file), file);
        // A damaged file has less than it claims, or parts in the same place.
        let file = linux(&[HEADER, (1, 5, MB, 900 * MB)]);
        assert!(leaves_out(&file, MB..4 * MB));
        let file = linux(&[HEADER, CODE, (1, 5, 2 * MB, 2 * MB)]);
        assert_eq!(read(&file), file);
    }

    /// `imports` is the address of what the header refers to. Addresses are higher by a
    /// page than places in the file.
    fn windows(flags: u32, imports: usize) -> Vec<u8> {
        let mut file = vec![7; 4 * MB];
        file[..1024].fill(0);
        let mut set = |at: usize, value: usize| {
            file[at..at + 4].copy_from_slice(&(value as u32).to_le_bytes());
        };
        set(0, 0x5a4d);
        set(0x3c, 0x80);
        set(0x80, 0x4550);
        set(0x84, 2 << 16 | 0x8664);
        set(0x94, 240);
        set(0x98, 0x20b);
        set(0x98 + 108, 16);
        set(0x98 + 120, imports);
        set(0x98 + 124, 40);
        let sections = [(1024, 2 * MB, flags), (3 * MB, MB, 0x4000_0040)];
        for (n, (start, size, flags)) in sections.into_iter().enumerate() {
            let at = 0x98 + 240 + 40 * n;
            for (field, value) in [(8, size), (12, start + 4096), (16, size), (20, start)] {
                set(at + field, value);
            }
            set(at + 36, flags as usize);
        }
        file
    }

    #[test]
    fn leaves_out_code_of_windows_programs() {
        let file = windows(0x6000_0020, 3 * MB + 5000);
        assert!(leaves_out(&file, HEAD..1024 + 2 * MB));
        // The code can have the names of libraries, or be data as well.
        let file = windows(0x6000_0020, MB);
        assert_eq!(read(&file), file);
        let file = windows(0xe000_0020, 3 * MB + 5000);
        assert_eq!(read(&file), file);
    }

    #[test]
    fn stops_at_the_limit() {
        let file = windows(0x6000_0020, 3 * MB + 5000);
        let mut bytes = Vec::new();
        read_rest(&mut bytes, &mut &file[..], 3 * MB as u64).unwrap();
        assert_eq!(bytes, file[..3 * MB]);
    }
}
