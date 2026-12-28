// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Unpacks packages, one file after the other. Nothing is written to the disk.

use std::{
    cell::Cell,
    fs::File,
    io::{self, BufReader, Cursor, Read, Seek},
    path::{Path, PathBuf},
};

use flate2::read::MultiGzDecoder;

use crate::Error;

/// Gets the name of each file and its content. Links have none.
pub(crate) type Visit<'a> = &'a mut dyn FnMut(&Path, Option<&mut dyn Read>);

/// What has to be in memory as a whole must not be larger.
const LARGEST_IN_MEMORY: u64 = 1 << 28;

/// The kinds of packages that can be opened.
#[derive(Clone, Copy)]
pub(crate) enum Archive {
    Gem,
    TarGz,
    Zip,
}

/// Where the bytes of a package come from.
pub(crate) enum Source<'a> {
    File(File),
    /// Another package.
    Stream(&'a mut dyn Read),
}

trait Seekable: Read + Seek {}
impl<T: Read + Seek> Seekable for T {}

impl<'a> Source<'a> {
    fn read(self) -> Box<dyn Read + 'a> {
        match self {
            Self::File(file) => Box::new(BufReader::new(file)),
            Self::Stream(data) => Box::new(BufReader::new(data)),
        }
    }

    /// For formats that begin with a list of places.
    fn seek(self) -> Result<Box<dyn Seekable>, Error> {
        match self {
            Self::File(file) => Ok(Box::new(BufReader::new(file))),
            Self::Stream(data) => {
                let mut bytes = Vec::new();
                data.take(LARGEST_IN_MEMORY).read_to_end(&mut bytes)?;
                if bytes.len() as u64 == LARGEST_IN_MEMORY {
                    return Err(Error::Unopened);
                }
                Ok(Box::new(Cursor::new(bytes)))
            }
        }
    }
}

impl Archive {
    pub fn of(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        // macOS keeps notes about a file next to it, under a similar name.
        if name.starts_with("._") {
            return None;
        }
        let ends = |suffixes: &[&str]| suffixes.iter().any(|suffix| name.ends_with(suffix));
        if ends(&[".zip", ".whl", ".jar"]) {
            Some(Self::Zip)
        } else if ends(&[".tar.gz", ".tgz"]) {
            Some(Self::TarGz)
        } else {
            ends(&[".gem"]).then_some(Self::Gem)
        }
    }

    pub fn each_file(
        self,
        source: Source<'_>,
        budget: &Budget,
        visit: Visit<'_>,
    ) -> Result<(), Error> {
        match self {
            Self::Gem => {
                let mut tar = tar::Archive::new(source.read());
                for entry in tar.entries()? {
                    let entry = entry?;
                    if *entry.path()? == *Path::new("data.tar.gz") {
                        return each_in_tar(MultiGzDecoder::new(entry), budget, visit);
                    }
                }
                Err(Error::Malformed("no data.tar.gz inside".into()))
            }
            Self::TarGz => each_in_tar(MultiGzDecoder::new(source.read()), budget, visit),
            Self::Zip => {
                let mut zip = zip::ZipArchive::new(source.seek()?)?;
                for index in 0..zip.len() {
                    let entry = zip.by_index(index)?;
                    if !entry.is_dir() {
                        let name = PathBuf::from(entry.name()?.into_owned());
                        budget.file()?;
                        visit(&name, Some(&mut budget.meter(entry)));
                        budget.check()?;
                    }
                }
                Ok(())
            }
        }
    }
}

fn each_in_tar(data: impl Read, budget: &Budget, visit: Visit<'_>) -> Result<(), Error> {
    let mut tar = tar::Archive::new(budget.meter(data));
    let mut entries = tar.entries()?;
    loop {
        // A name can be as long as a file, and would be in memory as a whole.
        let entry = budget.for_name(|| entries.next());
        let Some(entry) = entry else {
            return Ok(());
        };
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        if !kind.is_dir() {
            let name = entry.path()?.into_owned();
            budget.file()?;
            let is_link = kind.is_symlink() || kind.is_hard_link();
            visit(&name, (!is_link).then_some(&mut entry));
        }
        io::copy(&mut entry, &mut io::sink())?;
    }
}

/// How much a package may contain, together with all packages inside. Some
/// kilobytes can unpack to more than any computer can hold.
pub(crate) struct Budget {
    bytes: Cell<u64>,
    /// What is left for the name that is being read.
    name: Cell<Option<u64>>,
    files: Cell<u32>,
}

impl Budget {
    /// For a package of so many bytes. Real ones rarely grow to more than the
    /// tenfold.
    pub fn new(size: u64) -> Self {
        Self {
            bytes: Cell::new((1 << 30) + size.saturating_mul(100)),
            name: Cell::new(None),
            files: Cell::new(1_000_000),
        }
    }

    fn meter<R: Read>(&self, data: R) -> Metered<'_, R> {
        Metered { data, budget: self }
    }

    fn for_name<T>(&self, read: impl FnOnce() -> T) -> T {
        self.name.set(Some(1 << 20));
        let result = read();
        self.name.set(None);
        result
    }

    fn file(&self) -> Result<(), Error> {
        let left = self.files.get().checked_sub(1);
        self.files.set(left.ok_or_else(too_much)?);
        Ok(())
    }

    fn check(&self) -> Result<(), Error> {
        match self.bytes.get() {
            0 => Err(too_much()),
            _ => Ok(()),
        }
    }
}

fn too_much() -> Error {
    Error::Malformed("it unpacks to much more than real packages do, so the rest is unread".into())
}

struct Metered<'a, R> {
    data: R,
    budget: &'a Budget,
}

impl<R: Read> Read for Metered<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.data.read(buffer)?;
        let after = |left: u64| left.saturating_sub(count as u64);
        let budget = self.budget;
        budget.bytes.set(after(budget.bytes.get()));
        budget.name.set(budget.name.get().map(after));
        if budget.bytes.get() == 0 || budget.name.get() == Some(0) {
            return Err(io::Error::other(too_much()));
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use flate2::{Compression, write::GzEncoder};

    use super::*;

    fn tar_gz(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        for (name, data) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            tar.append_data(&mut header, name, *data).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    /// The names of the files, and whether all of them could be read.
    fn unpack(archive: Archive, data: &[u8], bytes: u64) -> (Vec<String>, bool) {
        let budget = Budget::new(0);
        budget.bytes.set(bytes);
        let mut names = Vec::new();
        let result = archive.each_file(Source::Stream(&mut &data[..]), &budget, &mut |name, _| {
            names.push(name.to_str().unwrap().to_owned());
        });
        (names, result.is_ok())
    }

    #[test]
    fn stops_when_a_package_is_a_bomb() {
        let zeros = vec![0; 1 << 22];
        let data = tar_gz(&[("a", &zeros), ("b", b"b")]);
        assert!(data.len() < 1 << 16);
        let all = ["a", "b"].map(str::to_owned);
        assert_eq!(unpack(Archive::TarGz, &data, 1 << 23), (all.into(), true));
        let (names, complete) = unpack(Archive::TarGz, &data, 1 << 21);
        assert_eq!((names.len(), complete), (1, false));

        // The name of a file can be just as large.
        let long = "a".repeat(1 << 21);
        let (names, complete) = unpack(Archive::TarGz, &tar_gz(&[(&long, b"")]), 1 << 23);
        assert_eq!((names.len(), complete), (0, false));
    }

    #[test]
    fn counts_the_same_data_each_time() {
        // Several entries of a ZIP file can share their data.
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for name in ["a", "b", "c"] {
            zip.start_file(name, options).unwrap();
            zip.write_all(&[0; 5000]).unwrap();
        }
        let data = zip.finish().unwrap().into_inner();
        let budget = Budget::new(0);
        budget.bytes.set(12_000);
        let mut read = 0;
        let result = Archive::Zip.each_file(
            Source::Stream(&mut &data[..]),
            &budget,
            &mut |_, content| read += io::copy(content.unwrap(), &mut io::sink()).unwrap_or(0),
        );
        assert_eq!(read, 10_000);
        assert!(matches!(result, Err(Error::Malformed(_))));
    }
}
