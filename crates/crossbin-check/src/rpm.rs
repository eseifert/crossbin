// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Packages for Fedora, RHEL, openSUSE and others: two headers, followed by an archive
//! of the program `cpio`. The headers are described in the
//! [manual](https://rpm-software-management.github.io/rpm/manual/). What it leaves out
//! about the archive comes from looking at packages.

use std::{
    collections::HashMap,
    io::{self, BufRead, BufReader, Cursor, Read},
    path::Path,
};

use crate::{
    Error,
    archive::{Budget, Compression, Item, Visit, is_executable},
};

/// The flag of requirements such as `foo < 3`.
const LESS: u64 = 1 << 1;
const REQUIRE_FLAGS: u32 = 1048;
const REQUIRE_NAME: u32 = 1049;
const REQUIRE_VERSION: u32 = 1050;

const FILE_SIZES: u32 = 1028;
const FILE_MODES: u32 = 1030;
const FILE_DEVICES: u32 = 1095;
const FILE_INODES: u32 = 1096;
const DIR_INDEXES: u32 = 1116;
const BASE_NAMES: u32 = 1117;
const DIR_NAMES: u32 = 1118;
const LONG_FILE_SIZES: u32 = 5008;

/// Visits what the package needs, as [`requirements`] in a file without a name, and
/// then its files.
pub(crate) fn each_file(
    mut package: impl BufRead,
    budget: &Budget,
    visit: Visit<'_>,
) -> Result<(), Error> {
    let mut lead = [0; 96];
    package.read_exact(&mut lead)?;
    if !lead.starts_with(b"\xed\xab\xee\xdb") {
        return Err(bad());
    }
    let signature = Header::read(&mut package)?;
    skip(&mut package, padding(signature.data.len() as u64, 8))?;
    let header = Header::read(&mut package)?;
    let requirements = requirements(&header);
    visit(Path::new(""), Item::file(&mut requirements.as_bytes()));

    let mut magic = [0; 6];
    package.read_exact(&mut magic)?;
    let compression = Compression::of_content(&magic).ok_or(Error::Unopened)?;
    let archive = compression.unpack(Cursor::new(magic).chain(package));
    each_in_cpio(
        BufReader::new(budget.meter(archive)),
        &header,
        budget,
        visit,
    )
}

fn bad() -> Error {
    Error::Malformed("not a package for RPM".into())
}

fn skip(data: &mut impl Read, count: u64) -> io::Result<()> {
    io::copy(&mut data.take(count), &mut io::sink())?;
    Ok(())
}

fn padding(size: u64, unit: u64) -> u64 {
    (unit - size % unit) % unit
}

/// A list of values with numbers instead of names.
struct Header {
    /// Where the values are, and how many.
    values: HashMap<u32, (usize, usize)>,
    data: Vec<u8>,
}

impl Header {
    fn read(package: &mut impl Read) -> Result<Self, Error> {
        /// For each of the two parts. Those of packages with 100,000 files have a
        /// quarter of it.
        const LARGEST: u64 = 1 << 26;
        let mut intro = [0; 16];
        package.read_exact(&mut intro)?;
        let count = number(&intro[8..12]) * 16;
        let size = number(&intro[12..]);
        if !intro.starts_with(b"\x8e\xad\xe8\x01") || count.max(size) > LARGEST {
            return Err(bad());
        }
        let mut part = |size: u64| -> Result<Vec<u8>, Error> {
            let mut bytes = Vec::new();
            package.take(size).read_to_end(&mut bytes)?;
            let is_whole = bytes.len() as u64 == size;
            is_whole.then_some(bytes).ok_or_else(bad)
        };
        let index = part(count)?;
        let entries = index.as_chunks::<16>().0.iter().map(|entry| {
            let field = |place: usize| number(&entry[place..place + 4]);
            (field(0) as u32, (field(8) as usize, field(12) as usize))
        });
        Ok(Self {
            values: entries.collect(),
            data: part(size)?,
        })
    }

    fn strings(&self, tag: u32) -> impl Iterator<Item = &[u8]> {
        let (start, count) = self.values.get(&tag).copied().unwrap_or_default();
        let data = self.data.get(start..).unwrap_or_default();
        data.split(|byte| *byte == 0).take(count)
    }

    /// One of several numbers of so many bytes.
    fn number(&self, tag: u32, size: usize, index: usize) -> Option<u64> {
        let (start, count) = *self.values.get(&tag)?;
        let start = start.checked_add(index.checked_mul(size)?)?;
        let bytes = self.data.get(start..start.checked_add(size)?)?;
        (index < count).then(|| number(bytes))
    }
}

/// The first byte is the highest.
fn number(bytes: &[u8]) -> u64 {
    (bytes.iter()).fold(0, |number, byte| number << 8 | u64::from(*byte))
}

/// What has to be installed first, one in each line, with the oldest version if there
/// is one: `glibc 2.28` or `libm.so.6(GLIBC_2.27)(64bit)`.
fn requirements(header: &Header) -> String {
    let mut all = String::new();
    let versions = header.strings(REQUIRE_VERSION);
    for (index, (name, version)) in header.strings(REQUIRE_NAME).zip(versions).enumerate() {
        all += &String::from_utf8_lossy(name);
        let flags = header.number(REQUIRE_FLAGS, 4, index);
        if flags.is_some_and(|flags| flags & LESS == 0) {
            all.push(' ');
            all += &String::from_utf8_lossy(version);
        }
        all.push('\n');
    }
    all
}

fn each_in_cpio(
    mut archive: impl Read,
    header: &Header,
    budget: &Budget,
    visit: Visit<'_>,
) -> Result<(), Error> {
    let mut files = None;
    loop {
        let mut magic = [0; 6];
        archive.read_exact(&mut magic)?;
        let entry = match &magic {
            b"070701" | b"070702" => Entry::read(&mut archive)?,
            // Packages with very large files, and all of version 6, only have the
            // place of the file in the header.
            b"07070X" => {
                let mut index = [0; 8];
                archive.read_exact(&mut index)?;
                skip(&mut archive, 2)?;
                let files = match &mut files {
                    Some(files) => files,
                    none => none.insert(Files::of(header)?),
                };
                files.entry(hexadecimal(&index)? as usize).ok_or_else(bad)?
            }
            _ => return Err(bad()),
        };
        if entry.name == "TRAILER!!!" {
            return Ok(());
        }
        let name = Path::new(&entry.name);
        let mut content = (&mut archive).take(entry.size);
        match entry.mode & 0o170_000 {
            0o100_000 => {
                budget.file()?;
                let executable = Some(is_executable(entry.mode as u32));
                let data = &mut content;
                visit(name, Item::File { data, executable });
            }
            0o120_000 => {
                budget.file()?;
                visit(name, Item::link(&mut content));
            }
            _ => {}
        }
        let rest = content.limit() + padding(entry.size, 4);
        skip(&mut archive, rest)?;
        budget.check()?;
    }
}

struct Entry {
    name: String,
    mode: u64,
    /// Of several names for the same file, only the last one has the content, and the
    /// others have the size 0.
    size: u64,
}

impl Entry {
    fn read(archive: &mut impl Read) -> Result<Self, Error> {
        let mut fields = [0; 104];
        archive.read_exact(&mut fields)?;
        let field = |index: usize| hexadecimal(&fields[index * 8..][..8]);
        let length = field(11)?;
        if length > 1 << 16 {
            return Err(bad());
        }
        let mut name = vec![0; length as usize];
        archive.read_exact(&mut name)?;
        skip(archive, padding(110 + length, 4))?;
        name.pop();
        Ok(Self {
            name: String::from_utf8_lossy(&name).into_owned(),
            mode: field(1)?,
            size: field(6)?,
        })
    }
}

fn hexadecimal(digits: &[u8]) -> Result<u64, Error> {
    let number = str::from_utf8(digits).ok();
    number
        .and_then(|digits| u64::from_str_radix(digits, 16).ok())
        .ok_or_else(bad)
}

/// What the header says about the files.
struct Files<'a> {
    header: &'a Header,
    directories: Vec<&'a [u8]>,
    names: Vec<&'a [u8]>,
    /// The last name of each file, by device and inode.
    last: HashMap<(u64, u64), usize>,
}

impl<'a> Files<'a> {
    fn of(header: &'a Header) -> Result<Self, Error> {
        /// More than a package may have anyway.
        const MOST: usize = 1 << 20;
        let strings = |tag| -> Result<Vec<_>, Error> {
            let all: Vec<_> = header.strings(tag).take(MOST).collect();
            (all.len() < MOST).then_some(all).ok_or_else(bad)
        };
        let names = strings(BASE_NAMES)?;
        let file = |index| Some((Self::inode(header, index)?, index));
        Ok(Self {
            header,
            directories: strings(DIR_NAMES)?,
            last: (0..names.len()).filter_map(file).collect(),
            names,
        })
    }

    fn inode(header: &Header, index: usize) -> Option<(u64, u64)> {
        let number = |tag| header.number(tag, 4, index);
        Some((number(FILE_DEVICES)?, number(FILE_INODES)?))
    }

    fn entry(&self, index: usize) -> Option<Entry> {
        let number = |tag, size| self.header.number(tag, size, index);
        let directory = self.directories.get(number(DIR_INDEXES, 4)? as usize)?;
        let name = [*directory, *self.names.get(index)?].concat();
        let size = number(LONG_FILE_SIZES, 8).or_else(|| number(FILE_SIZES, 4))?;
        let last = Self::inode(self.header, index).and_then(|inode| self.last.get(&inode));
        Some(Entry {
            name: String::from_utf8_lossy(&name).into_owned(),
            mode: number(FILE_MODES, 2)?,
            size: match last {
                Some(last) if *last != index => 0,
                _ => size,
            },
        })
    }
}
