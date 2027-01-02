// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Builds archives like those of 7-Zip.

/// How the files are packed.
pub struct Method<'a> {
    pub id: &'a [u8],
    pub options: &'a [u8],
    pub pack: fn(&[u8]) -> Vec<u8>,
}

pub const STORED: Method<'_> = Method {
    id: &[0],
    options: &[],
    pack: <[u8]>::to_vec,
};

fn number(value: usize) -> Vec<u8> {
    match value {
        0..0x80 => vec![value as u8],
        0x80..0x4000 => vec![0x80 | (value >> 8) as u8, value as u8],
        _ => [&[0xff][..], &(value as u64).to_le_bytes()].concat(),
    }
}

fn property(kind: u8, content: &[u8]) -> Vec<u8> {
    [&[kind][..], &number(content.len()), content].concat()
}

/// Describes one folder in the archive.
fn streams(at: usize, packed: usize, method: &Method<'_>, sizes: &[usize]) -> Vec<u8> {
    let mut list = [&[6][..], &number(at), &[1, 9], &number(packed), &[0]].concat();
    list.extend([7, 11, 1, 0, 1, 0x20 | method.id.len() as u8]);
    list.extend(method.id);
    list.extend(number(method.options.len()));
    list.extend(method.options);
    list.push(12);
    list.extend(number(sizes.iter().sum()));
    list.push(0);
    list.extend([8, 13]);
    list.extend(number(sizes.len()));
    if let Some((_, others)) = sizes.split_last().filter(|(_, others)| !others.is_empty()) {
        list.push(9);
        list.extend(others.iter().flat_map(|size| number(*size)));
    }
    list.extend([0, 0]);
    list
}

/// Files have a name, their content, and the permissions on Linux, or 0 from Windows.
/// Those without content are directories.
pub fn sevenz(method: &Method<'_>, files: &[(&str, Option<&[u8]>, u32)]) -> Vec<u8> {
    let contents: Vec<&[u8]> = files.iter().filter_map(|file| file.1).collect();
    let mut packed = (method.pack)(&contents.concat());
    let sizes: Vec<usize> = contents.iter().map(|content| content.len()).collect();
    let mut list = vec![1, 4];
    list.extend(streams(0, packed.len(), method, &sizes));
    list.push(5);
    list.extend(number(files.len()));
    let mut empty = vec![0; files.len().div_ceil(8)];
    for (index, _) in files
        .iter()
        .enumerate()
        .filter(|(_, file)| file.1.is_none())
    {
        empty[index / 8] |= 0x80 >> (index % 8);
    }
    list.extend(property(14, &empty));
    let names = files
        .iter()
        .flat_map(|file| file.0.encode_utf16().chain([0]));
    let names: Vec<u8> = [0]
        .into_iter()
        .chain(names.flat_map(u16::to_le_bytes))
        .collect();
    list.extend(property(17, &names));
    let attributes = files.iter().flat_map(|file| match file.2 {
        0 => 0x20_u32.to_le_bytes(),
        mode => (mode << 16 | 0x8020).to_le_bytes(),
    });
    let attributes: Vec<u8> = [1, 0].into_iter().chain(attributes).collect();
    list.extend(property(21, &attributes));
    list.extend([0, 0]);
    // The list is a packed file itself, and only its description is at the end.
    let description = [
        &[23][..],
        &streams(packed.len(), list.len(), &STORED, &[list.len()]),
    ];
    let description = description.concat();
    packed.extend(list);

    let mut file = b"7z\xbc\xaf\x27\x1c\0\x04\0\0\0\0".to_vec();
    file.extend((packed.len() as u64).to_le_bytes());
    file.extend((description.len() as u64).to_le_bytes());
    file.extend([0; 4]);
    file.extend(packed);
    file.extend(description);
    file
}
