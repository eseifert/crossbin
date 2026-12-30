// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Builds disk images of macOS.

use std::io::Write;

use bzip2::write::BzEncoder;
use flate2::write::ZlibEncoder;
use lzma_rust2::{XzOptions, XzWriter};

/// Path, permissions with the kind of file, and content.
pub type File<'a> = (&'a str, u16, &'a [u8]);

pub const PROGRAM: u16 = 0o100_755;
pub const LINK: u16 = 0o120_755;

#[derive(Clone, Copy, Debug)]
pub enum Method {
    Bzip2,
    /// Without really making it smaller.
    Lzfse,
    Plain,
    /// One that Crossbin does not know.
    Unknown,
    Xz,
    Zlib,
}

/// A `.dmg` file with one partition. Every part has so many sectors, and those with
/// nothing but zeros are left out.
pub fn build(disk: &[u8], method: Method, sectors: usize) -> Vec<u8> {
    let mut file = Vec::new();
    let mut table = b"mish\0\0\0\x01".to_vec();
    table.resize(200, 0);
    let parts: Vec<&[u8]> = disk.chunks(sectors * 512).collect();
    table.extend((parts.len() as u32 + 1).to_be_bytes());
    let mut entry = |kind: u32, start: usize, size: usize, place: usize, packed: usize| {
        table.extend(kind.to_be_bytes());
        table.extend([0; 4]);
        let numbers = [start, size, place, packed].map(|number| (number as u64).to_be_bytes());
        table.extend(numbers.as_flattened());
    };
    for (index, part) in parts.iter().enumerate() {
        let packed = pack(part, method);
        let (kind, packed) = match method {
            _ if part.iter().all(|byte| *byte == 0) => (0, Vec::new()),
            Method::Bzip2 => (0x8000_0006, packed),
            Method::Lzfse => (0x8000_0007, packed),
            Method::Plain => (1, packed),
            Method::Unknown => (0x8000_0004, packed),
            Method::Xz => (0x8000_0008, packed),
            Method::Zlib => (0x8000_0005, packed),
        };
        let (start, size) = (index * sectors, part.len() / 512);
        entry(kind, start, size, file.len(), packed.len());
        file.extend(packed);
    }
    entry(0xffff_ffff, disk.len() / 512, 0, file.len(), 0);

    let place = file.len() as u64;
    let list = format!(
        "<plist><dict><key>blkx</key><array><dict><key>Data</key><data>\n\t{}\n</data></dict></array></dict></plist>",
        base64(&table)
    );
    file.extend(list.bytes());
    let mut trailer = b"koly".to_vec();
    trailer.resize(216, 0);
    trailer.extend(place.to_be_bytes());
    trailer.extend((list.len() as u64).to_be_bytes());
    trailer.resize(512, 0);
    file.extend(trailer);
    file
}

fn pack(data: &[u8], method: Method) -> Vec<u8> {
    let packed = match method {
        Method::Bzip2 => {
            let mut out = BzEncoder::new(Vec::new(), bzip2::Compression::fast());
            out.write_all(data).and_then(|()| out.finish())
        }
        Method::Lzfse => {
            let size = (data.len() as u32).to_le_bytes();
            Ok([b"bvx-", &size, data, b"bvx$"].concat())
        }
        Method::Plain | Method::Unknown => Ok(data.to_vec()),
        Method::Xz => {
            let mut out = XzWriter::new(Vec::new(), XzOptions::with_preset(1)).unwrap();
            out.write_all(data).and_then(|()| out.finish())
        }
        Method::Zlib => {
            let mut out = ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            out.write_all(data).and_then(|()| out.finish())
        }
    };
    packed.unwrap()
}

fn base64(data: &[u8]) -> String {
    const DIGITS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = String::new();
    for bytes in data.chunks(3) {
        let bits = (0..3).fold(0, |all, index| {
            all << 8 | u32::from(*bytes.get(index).unwrap_or(&0))
        });
        for index in 0..4 {
            let digit = bits >> (18 - 6 * index) & 63;
            text.push(match index <= bytes.len() {
                true => DIGITS[digit as usize].into(),
                false => '=',
            });
        }
    }
    text
}

/// The number of a file or directory, that of the directory around it, and its name.
type Entry<'a> = (u32, u32, &'a str);

/// Splits paths into directories and files.
fn tree<'a>(files: &[File<'a>]) -> (Vec<Entry<'a>>, Vec<Entry<'a>>) {
    let mut directories: Vec<Entry<'_>> = Vec::new();
    let mut found = Vec::new();
    let mut next = 16;
    for (path, ..) in files {
        let mut around = 2;
        let mut names = path.split('/').peekable();
        while let Some(name) = names.next() {
            let known = directories.iter().find(|d| (d.1, d.2) == (around, name));
            match known {
                Some(known) if names.peek().is_some() => around = known.0,
                _ => {
                    let list = match names.peek() {
                        Some(_) => &mut directories,
                        None => &mut found,
                    };
                    list.push((next, around, name));
                    around = next;
                    next += 1;
                }
            }
        }
    }
    (directories, found)
}

/// A disk with the file system HFS+. Files are in two pieces if they are longer than one
/// block.
pub fn hfs(files: &[File<'_>]) -> Vec<u8> {
    const BLOCK: usize = 4096;
    let (directories, numbers) = tree(files);
    // The catalog follows the header, and its second node lists everything.
    let mut disk = vec![0; 3 * BLOCK];
    let key = |around: u32, name: &str| {
        let name: Vec<u16> = name.encode_utf16().collect();
        let mut key = around.to_be_bytes().to_vec();
        key.extend((name.len() as u16).to_be_bytes());
        key.extend(name.iter().flat_map(|unit| unit.to_be_bytes()));
        [&(key.len() as u16).to_be_bytes()[..], &key].concat()
    };
    let mut entries = Vec::new();
    for (number, around, name) in directories {
        let mut data = [0; 88];
        data[1] = 1;
        data[8..12].copy_from_slice(&number.to_be_bytes());
        entries.push([key(around, name), data.to_vec()].concat());
    }
    for ((number, around, name), (_, mode, content)) in numbers.into_iter().zip(files) {
        let mut data = [0; 248];
        data[1] = 2;
        data[8..12].copy_from_slice(&number.to_be_bytes());
        data[42..44].copy_from_slice(&mode.to_be_bytes());
        data[88..96].copy_from_slice(&(content.len() as u64).to_be_bytes());
        let (first, second) = content.split_at(content.len().min(BLOCK));
        // The second piece comes first on the disk.
        for (index, piece) in [(1, second), (0, first)] {
            let blocks = piece.len().div_ceil(BLOCK);
            let place = [disk.len() / BLOCK, blocks].map(|number| (number as u32).to_be_bytes());
            data[104 + index * 8..][..8].copy_from_slice(place.as_flattened());
            disk.extend(piece);
            disk.resize(disk.len().next_multiple_of(BLOCK), 0);
        }
        entries.push([key(around, name), data.to_vec()].concat());
    }

    let header = &mut disk[1024..];
    header[..2].copy_from_slice(b"H+");
    header[40..44].copy_from_slice(&(BLOCK as u32).to_be_bytes());
    header[272..280].copy_from_slice(&(2 * BLOCK as u64).to_be_bytes());
    header[288..296].copy_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2]);
    let (first, node) = disk[BLOCK..3 * BLOCK].split_at_mut(BLOCK);
    first[27] = 1;
    first[32..34].copy_from_slice(&(BLOCK as u16).to_be_bytes());
    node[8] = 0xff;
    node[10..12].copy_from_slice(&(entries.len() as u16).to_be_bytes());
    let mut place = 14;
    for (index, entry) in entries
        .iter()
        .map(Vec::as_slice)
        .chain([&[][..]])
        .enumerate()
    {
        let list = BLOCK - 2 * (index + 1);
        assert!(place + entry.len() <= list, "too many files for one node");
        node[place..][..entry.len()].copy_from_slice(entry);
        node[list..][..2].copy_from_slice(&(place as u16).to_be_bytes());
        place += entry.len();
    }
    disk
}

/// The same with the file system APFS.
pub fn apfs(files: &[File<'_>]) -> Vec<u8> {
    const BLOCK: usize = 4096;
    const VOLUME: u64 = 1000;
    const TREE: u64 = 1001;
    let (directories, numbers) = tree(files);
    let long = |number: u32| u64::from(number).to_le_bytes();
    let key = |number: u32, kind: u64| (u64::from(number) | kind << 60).to_le_bytes().to_vec();
    let mut entries: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    // Blocks for the container, its table, that of the volume, and so on.
    let mut disk = vec![0; 8 * BLOCK];

    let mut add_name = |(number, around, name): Entry<'_>, kind: u16| {
        let mut key = key(around, 9);
        key.extend([name.len() as u8 + 1, 0, 0, 0]);
        key.extend(name.bytes().chain([0]));
        let value = [&long(number)[..], &[0; 8], &kind.to_le_bytes()].concat();
        entries.push((key, value));
    };
    directories.iter().for_each(|entry| add_name(*entry, 4));
    numbers.iter().for_each(|entry| add_name(*entry, 8));
    for ((number, around, _), (_, mode, content)) in numbers.into_iter().zip(files) {
        let content_number = number + 5000;
        // Links have no content, but an attribute.
        let mut content = *content;
        if *mode == LINK {
            let name = b"com.apple.fs.symlink\0";
            let key = [&key(number, 4)[..], &[name.len() as u8, 0], name].concat();
            let size = (content.len() as u16 + 1).to_le_bytes();
            entries.push((key, [&[2, 0], &size, content, &[0]].concat()));
            content = b"";
        }
        let mut inode = [long(around), long(content_number)].concat();
        inode.resize(80, 0);
        inode.extend(mode.to_le_bytes());
        inode.resize(92, 0);
        // The name with three characters, and the size.
        inode.extend([2, 0, 48, 0, 4, 2, 3, 0, 8, 0x20, 40, 0]);
        inode.extend(*b"abc\0\0\0\0\0");
        inode.extend((content.len() as u64).to_le_bytes());
        inode.resize(inode.len() + 32, 0);
        entries.push((key(number, 3), inode));
        let (first, second) = content.split_at(content.len().min(BLOCK));
        // The second piece comes first on the disk, and in the list.
        for (start, piece) in [(BLOCK, second), (0, first)] {
            if piece.is_empty() {
                continue;
            }
            let place = (disk.len() / BLOCK) as u64;
            disk.extend(piece);
            disk.resize(disk.len().next_multiple_of(BLOCK), 0);
            let key = [
                key(content_number, 8),
                (start as u64).to_le_bytes().to_vec(),
            ]
            .concat();
            let size = piece.len().next_multiple_of(BLOCK) as u64;
            let value = [size, place, 0].map(u64::to_le_bytes);
            entries.push((key, value.as_flattened().to_vec()));
        }
    }

    let mut put = |number: usize, at: usize, bytes: &[u8]| {
        disk[number * BLOCK + at..][..bytes.len()].copy_from_slice(bytes);
    };
    // Two versions of the container. Only the newer one knows the volume.
    for (number, version, volume) in [(0, 1, 0), (1, 2, VOLUME)] {
        put(number, 16, &[version]);
        put(number, 32, b"NXSB");
        put(number, 36, &(BLOCK as u32).to_le_bytes());
        put(number, 104, &1_u32.to_le_bytes());
        put(number, 112, &1_u64.to_le_bytes());
        put(number, 160, &2_u64.to_le_bytes());
        put(number, 184, &volume.to_le_bytes());
    }
    put(4, 32, b"APSB");
    put(4, 56, &1_u64.to_le_bytes());
    put(4, 128, &5_u64.to_le_bytes());
    put(4, 136, &TREE.to_le_bytes());
    put(4, 264, &1_u64.to_le_bytes());
    // Tables with one entry, and the block of the table's only node.
    for (table, number, place) in [(2, VOLUME, 4_u64), (5, TREE, 7)] {
        put(table, 48, &(table as u64 + 1).to_le_bytes());
        let key = [number, 1].map(u64::to_le_bytes).as_flattened().to_vec();
        let value = [0, place].map(u64::to_le_bytes).as_flattened().to_vec();
        put(table + 1, 0, &node(&[(key, value)], true));
    }
    put(7, 0, &node(&entries, false));
    disk
}

/// The only block of a tree.
fn node(entries: &[(Vec<u8>, Vec<u8>)], is_fixed: bool) -> Vec<u8> {
    let mut list = Vec::new();
    let mut keys: Vec<u8> = Vec::new();
    let mut values: Vec<u8> = Vec::new();
    for (key, value) in entries {
        // The places of values count from the end.
        values.splice(..0, value.iter().copied());
        let all = [keys.len(), key.len(), values.len(), value.len()];
        let numbers = all.map(|number| (number as u16).to_le_bytes());
        match is_fixed {
            true => list.extend([numbers[0], numbers[2]].concat()),
            false => list.extend(numbers.as_flattened()),
        }
        keys.extend(key);
    }
    let mut node = vec![0; 32];
    node.push(1 | 2 | if is_fixed { 4 } else { 0 });
    node.resize(36, 0);
    node.extend((entries.len() as u32).to_le_bytes());
    node.extend([0, 0]);
    node.extend((list.len() as u16).to_le_bytes());
    node.resize(56, 0);
    node.extend(list);
    node.extend(keys);
    let start = 4096 - 40 - values.len();
    assert!(node.len() <= start, "too many files for one block");
    node.resize(start, 0);
    node.extend(values);
    node.resize(4096, 0);
    node
}
