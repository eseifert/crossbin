// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Files in tar archives without their long runs of zeros. The `tar` of macOS leaves
//! these out without being asked, also from programs.

use std::{
    io::{self, BufRead, BufReader, Read},
    ops::Range,
    path::PathBuf,
};

use crate::{Error, archive::Budget};

/// What stands in front of the name in the archive, so that programs which do not know
/// about the zeros write the file somewhere else.
const PLACEHOLDER: &str = "GNUSparseFile.";

/// More parts than any real file has.
const MOST_PARTS: usize = 1 << 20;

#[derive(Default)]
pub(crate) struct Sparse {
    pub name: Option<PathBuf>,
    version: (Option<u64>, Option<u64>),
    size: Option<u64>,
}

impl Sparse {
    pub fn of(entry: &mut tar::Entry<'_, impl Read>) -> io::Result<Option<Self>> {
        let mut sparse = None;
        for extension in entry.pax_extensions()?.into_iter().flatten().flatten() {
            let Some(key) = extension.key_bytes().strip_prefix(b"GNU.sparse.") else {
                continue;
            };
            let sparse = sparse.get_or_insert_with(Self::default);
            let number = || extension.value().ok()?.parse().ok();
            match key {
                b"major" => sparse.version.0 = number(),
                b"minor" => sparse.version.1 = number(),
                b"name" => {
                    let name = String::from_utf8_lossy(extension.value_bytes());
                    sparse.name = Some(name.into_owned().into());
                }
                b"realsize" => sparse.size = number(),
                _ => {}
            }
        }
        if sparse.is_none() {
            let path = entry.path()?;
            let mut folders = path.iter().map(|part| part.to_string_lossy());
            sparse = (folders.any(|part| part.starts_with(PLACEHOLDER))).then(Self::default);
        }
        Ok(sparse)
    }

    /// The file as it was before.
    pub fn content<'a, R: Read>(self, data: R, budget: &'a Budget) -> Content<'a, R> {
        Content {
            sparse: self,
            data: BufReader::new(data),
            budget,
            parts: None,
            position: 0,
        }
    }
}

pub(crate) struct Content<'a, R> {
    sparse: Sparse,
    data: BufReader<R>,
    budget: &'a Budget,
    /// What is not left out, the last part first.
    parts: Option<Vec<Range<u64>>>,
    position: u64,
}

fn bad() -> io::Error {
    io::Error::other(Error::Malformed(
        "the list of the zeros that were left out is damaged".into(),
    ))
}

impl<R: Read> Content<'_, R> {
    /// The list stands in front of the content: how many parts there are, then the
    /// beginning and the length of each one.
    fn read_parts(&mut self) -> io::Result<Vec<Range<u64>>> {
        let (Some(size), (Some(1), Some(0))) = (self.sparse.size, self.sparse.version) else {
            // Old versions of GNU tar did it in other ways.
            return Err(io::Error::other(Error::Unopened));
        };
        let mut length = 0;
        let mut number = || -> io::Result<u64> {
            let mut line = Vec::new();
            length += (&mut self.data).take(21).read_until(b'\n', &mut line)?;
            let digits = line
                .strip_suffix(b"\n")
                .and_then(|l| str::from_utf8(l).ok());
            digits.and_then(|d| d.parse().ok()).ok_or_else(bad)
        };
        let count = usize::try_from(number()?).map_err(|_| bad())?;
        if count > MOST_PARTS {
            return Err(bad());
        }
        let mut parts = Vec::new();
        let mut last = 0;
        for _ in 0..count {
            let start = number()?;
            let end = start.checked_add(number()?).ok_or_else(bad)?;
            if start < last || end > size {
                return Err(bad());
            }
            last = end;
            parts.push(start..end);
        }
        // The content begins with the next block.
        let rest = length.next_multiple_of(512) - length;
        io::copy(&mut (&mut self.data).take(rest as u64), &mut io::sink())?;
        parts.push(size..size);
        parts.reverse();
        Ok(parts)
    }
}

impl<R: Read> Read for Content<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut parts = match self.parts.take() {
            Some(parts) => parts,
            None => self.read_parts()?,
        };
        while parts.last().is_some_and(|part| part.end <= self.position) {
            parts.pop();
        }
        let part = parts.last().cloned();
        self.parts = Some(parts);
        let Some(part) = part.filter(|_| !buffer.is_empty()) else {
            return Ok(0);
        };
        let zeros = part.start.saturating_sub(self.position);
        let count = if zeros > 0 {
            let count =
                usize::try_from(zeros).map_or(buffer.len(), |zeros| zeros.min(buffer.len()));
            buffer[..count].fill(0);
            // Some bytes in the list can stand for more than any computer can hold.
            self.budget.spend(count).map_err(io::Error::other)?;
            count
        } else {
            let left = part.end - self.position;
            let count = (&mut self.data).take(left).read(buffer)?;
            if count == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            count
        };
        self.position += count as u64;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::archive::{Archive, Compression, Item, Source};

    /// Name and content of the only file in an archive.
    fn unpack(name: &str, extensions: &[(&str, &str)], data: &[u8]) -> (PathBuf, Option<Vec<u8>>) {
        let mut tar = tar::Builder::new(Vec::new());
        let extensions = extensions.iter().map(|(k, v)| (*k, v.as_bytes()));
        tar.append_pax_extensions(extensions).unwrap();
        let mut header = tar::Header::new_ustar();
        header.set_size(data.len() as u64);
        tar.append_data(&mut header, name, data).unwrap();
        let tar = tar.into_inner().unwrap();
        let mut found = None;
        let source = Source::Stream(&mut &tar[..]);
        let _ = Archive::Tar(Compression::None).each_file(
            source,
            &Budget::new(0),
            &mut |name, item| {
                let mut content = Vec::new();
                let Item::File { data, .. } = item else {
                    panic!("a link");
                };
                let result = data.read_to_end(&mut content);
                found = Some((name.to_owned(), result.ok().map(|_| content)));
            },
        );
        found.unwrap()
    }

    fn with_list(list: &str, content: &[u8]) -> Vec<u8> {
        let mut data = list.as_bytes().to_vec();
        data.resize(data.len().next_multiple_of(512), 0);
        data.extend(content);
        data
    }

    const NAME: &str = "./GNUSparseFile.0/tool";

    fn header(size: &str) -> [(&str, &str); 4] {
        [
            ("GNU.sparse.major", "1"),
            ("GNU.sparse.minor", "0"),
            ("GNU.sparse.name", "./bin/tool"),
            ("GNU.sparse.realsize", size),
        ]
    }

    #[test]
    fn puts_the_zeros_back() {
        let cases: [(&str, &str, &[u8], &[u8]); 4] = [
            ("2\n0\n2\n4\n1\n", "6", b"abc", b"ab\0\0c\0"),
            ("2\n1\n2\n3\n0\n", "3", b"ab", b"\0ab"),
            ("0\n", "3", b"", b"\0\0\0"),
            ("1\n0\n0\n", "0", b"", b""),
        ];
        for (list, size, data, expected) in cases {
            let (name, content) = unpack(NAME, &header(size), &with_list(list, data));
            assert_eq!(name, Path::new("./bin/tool"));
            assert_eq!(content.as_deref(), Some(expected), "{list:?}");
        }
        // The list can be longer than one block.
        let list: String = (0..300).map(|i| format!("{}\n1\n", i * 2)).collect();
        let data = with_list(&format!("300\n{list}"), &[b'a'; 300]);
        let content = unpack(NAME, &header("600"), &data).1;
        assert_eq!(content, Some(b"a\0".repeat(300)));
    }

    #[test]
    fn says_what_cannot_be_read() {
        let damaged = [
            ("", "9"),
            ("1\n", "9"),
            ("1\n0\n", "9"),
            ("1\n0\n-1\n", "9"),
            ("1\n0\n9", "9"),
            ("1\n0\n10\n", "9"),
            ("2\n4\n1\n0\n1\n", "9"),
            ("2\n0\n3\n2\n1\n", "9"),
            ("1\n18446744073709551615\n1\n", "9"),
            ("99999999999999999999\n", "9"),
            ("18446744073709551615\n", "9"),
            ("1\n0\n4\n", "9"),
            ("1\n0\n1\n", "a"),
            // Nobody has that much memory.
            ("1\n0\n1\n", "18446744073709551615"),
        ];
        for (list, size) in damaged {
            let (_, content) = unpack(NAME, &header(size), &with_list(list, b"abc"));
            assert_eq!(content, None, "{list:?}");
        }
        // Old versions of GNU tar wrote the list into the header.
        let old = [("GNU.sparse.size", "9"), ("GNU.sparse.map", "0,1")];
        assert_eq!(unpack("tool", &old, b"a").1, None);
        assert_eq!(unpack(NAME, &[("mtime", "1")], b"a").1, None);
    }
}
