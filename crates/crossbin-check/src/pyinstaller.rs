// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Opens programs that PyInstaller has made. They are a small loader, followed by an
//! archive with the program in Python, and often with Python and all libraries. The
//! loader unpacks these into a temporary folder.

use std::{ffi::CStr, ops::Range, path::Path};

use crate::{
    Error,
    archive::{Budget, Compression, Item, Visit},
};

const COOKIE: &[u8] = b"MEI\x0c\x0b\x0a\x0b\x0e";
const COOKIE_SIZE: usize = 88;

#[derive(Default)]
pub(crate) struct Archive {
    /// Libraries and data. Empty if they are files next to the program.
    files: Vec<File>,
    /// Some of them are only inside of another program, or the list is damaged.
    pub incomplete: bool,
    /// Next to the program, if the libraries are not directly there.
    pub folder: Option<String>,
}

struct File {
    name: String,
    /// `None` for a link.
    compression: Option<Compression>,
    start: usize,
    size: usize,
}

impl Archive {
    /// Whether the libraries are inside, and not in files next to the program.
    pub fn has_files(&self) -> bool {
        self.incomplete || !self.files.is_empty()
    }

    /// `data` is the whole program.
    pub fn each_file(&self, data: &[u8], budget: &Budget, visit: Visit<'_>) -> Result<(), Error> {
        for file in &self.files {
            budget.file()?;
            let content = data
                .get(file.start..)
                .and_then(|rest| rest.get(..file.size));
            let content = content.ok_or_else(|| {
                Error::Malformed("the files that PyInstaller has put into it are damaged".into())
            })?;
            let content = file.compression.map(|how| how.unpack(content));
            let mut content = content.map(|content| budget.meter(content));
            let item = content
                .as_mut()
                .map_or(Item::Link(None), |data| Item::file(data));
            visit(Path::new(&file.name), item);
            budget.check()?;
        }
        Ok(())
    }
}

fn number(data: &[u8], at: usize) -> Option<usize> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes(bytes.try_into().ok()?) as usize)
}

pub(crate) fn read(data: &[u8]) -> Option<Archive> {
    // Only the list of sections or a signature follows, which has some bytes for each
    // page of the file.
    let rest = data.len() / 64 + (1 << 16);
    let end = data.len().saturating_sub(rest);
    let cookie = end + memchr::memmem::rfind(&data[end..], COOKIE)?;
    let start = (cookie + COOKIE_SIZE).checked_sub(number(data, cookie + 8)?)?;
    let list = start + number(data, cookie + 12)?;
    let end = list + number(data, cookie + 16)?;
    if end > cookie {
        // Something else that has the same bytes, such as a tool for these programs.
        return None;
    }
    let damaged = || Archive {
        incomplete: true,
        ..Archive::default()
    };
    Some(read_list(data, start, list..end).unwrap_or_else(damaged))
}

fn read_list(data: &[u8], start: usize, list: Range<usize>) -> Option<Archive> {
    let mut archive = Archive::default();
    let mut entry = list.start;
    while entry < list.end {
        // The length of the entry, where the content is, its size here and unpacked,
        // whether it is compressed, its kind, and its name.
        let next = entry + number(data, entry)?;
        let (kind, name) = data.get(entry + 17..next)?.split_first()?;
        match kind {
            // Libraries, data, links, and packages for Python.
            b'b' | b'x' | b'n' | b'Z' => {
                let compression = match data.get(entry + 16)? {
                    0 => Compression::None,
                    _ => Compression::Zlib,
                };
                let name = name.split(|byte| *byte == 0).next()?;
                archive.files.push(File {
                    name: String::from_utf8_lossy(name).replace('\\', "/"),
                    compression: (*kind != b'n').then_some(compression),
                    start: start + number(data, entry + 4)?,
                    size: number(data, entry + 8)?,
                });
            }
            b'd' => archive.incomplete = true,
            b'o' => {
                let folder = name.strip_prefix(b"pyi-contents-directory ");
                let folder = folder.and_then(|text| CStr::from_bytes_until_nul(text).ok());
                let folder = folder.and_then(|text| text.to_str().ok());
                // A path could lead out of the package.
                let folder =
                    folder.filter(|name| !name.contains(['/', '\\', ':']) && *name != "..");
                archive.folder = folder.map(str::to_owned).or(archive.folder);
            }
            _ => {}
        }
        entry = next;
    }
    Some(archive)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The end of a program with these kinds of entries, and their names.
    fn program(entries: &[(u8, &str)]) -> Vec<u8> {
        let mut list = Vec::new();
        for (kind, name) in entries {
            let length = 18 + name.len() as u8 + 1;
            list.extend([
                0, 0, 0, length, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, *kind,
            ]);
            list.extend(name.bytes().chain([0]));
        }
        let mut data = b"loader and content".to_vec();
        let size = (7 + list.len() + COOKIE_SIZE) as u32;
        data.extend(&list);
        data.extend(COOKIE);
        for number in [size, 7, list.len() as u32, 313] {
            data.extend(number.to_be_bytes());
        }
        data.resize(data.len() + 64, 0);
        data.extend(b"signature");
        data
    }

    #[test]
    fn reads_the_list_of_the_archive() {
        let one = read(&program(&[(b's', "main"), (b'b', "x.so")])).unwrap();
        assert!(one.has_files() && one.folder.is_none());
        let folder = |name| {
            let option = format!("pyi-contents-directory {name}");
            let all = read(&program(&[(b'o', &option), (b's', "main")])).unwrap();
            assert!(!all.has_files());
            all.folder
        };
        assert_eq!(folder("_internal").as_deref(), Some("_internal"));
        assert_eq!(folder("../../x"), None);
        assert!(read(b"MZ").is_none());
    }

    #[test]
    fn survives_nonsense() {
        let good = program(&[(b'o', "pyi-contents-directory x"), (b'b', "x.so")]);
        for at in 0..good.len() {
            for value in [0, 1, 0xff] {
                let mut data = good.clone();
                data[at] = value;
                read(&data);
            }
            read(&good[..at]);
        }
    }
}
