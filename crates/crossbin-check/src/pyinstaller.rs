// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Recognises programs that PyInstaller has made. They are a small loader, followed by
//! an archive with the program in Python, and often with Python and all libraries.

use std::ffi::CStr;

const COOKIE: &[u8] = b"MEI\x0c\x0b\x0a\x0b\x0e";
const COOKIE_SIZE: usize = 88;

pub(crate) struct Archive {
    /// Libraries are inside, and not in files next to the program.
    pub has_libraries: bool,
    /// Next to the program, if the libraries are not directly there. The loader makes the
    /// system look there.
    pub folder: Option<String>,
}

pub(crate) fn read(data: &[u8]) -> Option<Archive> {
    // Only the list of sections or a signature follows, which has some bytes for each
    // page of the file.
    let rest = data.len() / 64 + (1 << 16);
    let end = data.len().saturating_sub(rest);
    let cookie = end + memchr::memmem::rfind(&data[end..], COOKIE)?;
    let number = |at: usize| -> Option<usize> {
        let bytes = data.get(at..at.checked_add(4)?)?;
        Some(u32::from_be_bytes(bytes.try_into().ok()?) as usize)
    };
    let start = (cookie + COOKIE_SIZE).checked_sub(number(cookie + 8)?)?;
    let mut entry = start + number(cookie + 12)?;
    let end = entry + number(cookie + 16)?;
    let mut archive = Archive {
        has_libraries: false,
        folder: None,
    };
    while entry < end {
        // The length of the entry, three numbers, whether it is compressed, its kind,
        // and its name.
        let next = entry + number(entry)?;
        let (kind, name) = data.get(entry + 17..next)?.split_first()?;
        match kind {
            b'b' => archive.has_libraries = true,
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
        assert!(one.has_libraries && one.folder.is_none());
        let folder = |name| {
            let option = format!("pyi-contents-directory {name}");
            let all = read(&program(&[(b'o', &option), (b's', "main")])).unwrap();
            assert!(!all.has_libraries);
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
