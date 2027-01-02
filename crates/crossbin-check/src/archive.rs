// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Unpacks packages, one file after the other. Nothing is written to the disk.

use std::{
    borrow::Cow,
    cell::Cell,
    fs::File,
    io::{self, BufRead, BufReader, Cursor, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

use bzip2::bufread::MultiBzDecoder;
use flate2::bufread::{DeflateDecoder, MultiGzDecoder, ZlibDecoder};
use lzma_rust2::{LzmaReader, XzReader};
use object::{Endianness, FileKind, elf, read::elf::FileHeader};
use ruzstd::decoding::{
    BlockDecodingStrategy, FrameDecoder,
    errors::{FrameDecoderError, ReadFrameHeaderError},
};

use crate::{Error, dmg, msi, rpm, sevenz, sparse::Sparse, squashfs::Squashfs};

/// Gets the name of each file, and what the package has of it.
pub(crate) type Visit<'a> = &'a mut dyn FnMut(&Path, Item<'_>);

pub(crate) enum Item<'a> {
    File {
        data: &'a mut dyn Read,
        /// Whether people can start it after unpacking. `None` if that is not known, or
        /// not up to the package.
        executable: Option<bool>,
    },
    /// With the path that it leads to, if that is known.
    Link(Option<PathBuf>),
}

/// Neither Linux nor macOS allows longer paths.
pub(crate) const LONGEST_LINK: u64 = 4096;

impl<'a> Item<'a> {
    pub fn file(data: &'a mut dyn Read) -> Self {
        Self::File {
            data,
            executable: None,
        }
    }

    /// Most formats store the path as if it were the content of a file.
    pub fn link(data: impl Read) -> Self {
        let mut to = String::new();
        let read = data.take(LONGEST_LINK).read_to_string(&mut to);
        Self::Link(read.is_ok().then(|| to.into()))
    }
}

/// Whether anybody may start a file with these permissions.
pub(crate) fn is_executable(mode: u32) -> bool {
    mode & 0o111 != 0
}

/// What has to be in memory as a whole must not be larger.
pub(crate) const LARGEST_IN_MEMORY: u64 = 1 << 28;

/// The kinds of packages that can be opened.
#[derive(Clone, Copy)]
pub(crate) enum Archive {
    AppImage,
    Deb,
    Dmg,
    Gem,
    Msi,
    Rpm,
    SevenZip,
    Tar(Compression),
    Zip,
}

#[derive(Clone, Copy)]
pub(crate) enum Compression {
    Bzip2,
    Deflate,
    Gzip,
    None,
    Xz,
    /// Gzip without a header.
    Zlib,
    Zstd,
}

impl Compression {
    fn of(name: &str) -> Option<Self> {
        let endings = [
            (".tar", Self::None),
            (".tar.bz2", Self::Bzip2),
            (".tbz2", Self::Bzip2),
            (".tar.gz", Self::Gzip),
            (".tgz", Self::Gzip),
            (".tar.xz", Self::Xz),
            (".txz", Self::Xz),
            (".tar.zst", Self::Zstd),
            (".tzst", Self::Zstd),
        ];
        let known = endings.iter().find(|(ending, _)| name.ends_with(ending));
        known.map(|(_, compression)| *compression)
    }

    /// Goes by the first six bytes, for packages that may contain any of them.
    pub fn of_content(magic: &[u8; 6]) -> Option<Self> {
        let known: [(&[u8], _); 5] = [
            (b"BZh", Self::Bzip2),
            (b"\x1f\x8b", Self::Gzip),
            (b"07070", Self::None),
            (b"\xfd7zXZ\0", Self::Xz),
            (b"\x28\xb5\x2f\xfd", Self::Zstd),
        ];
        let known = known.iter().find(|(start, _)| magic.starts_with(start));
        known.map(|(_, compression)| *compression)
    }

    pub fn unpack<'a>(self, data: impl BufRead + 'a) -> Box<dyn Read + 'a> {
        self.unpack_any(Box::new(data))
    }

    /// Takes only one type, or the program would contain each decoder several times.
    fn unpack_any<'a>(self, data: Box<dyn BufRead + 'a>) -> Box<dyn Read + 'a> {
        /// In kilobytes. `xz -9` needs a quarter of it. A damaged file could ask for more
        /// than there is.
        const MOST_MEMORY: u32 = 1 << 18;
        match self {
            Self::Bzip2 => Box::new(MultiBzDecoder::new(data)),
            Self::Deflate => Box::new(DeflateDecoder::new(data)),
            Self::Gzip => Box::new(MultiGzDecoder::new(data)),
            Self::None => data,
            Self::Xz => Box::new(XzReader::new_mem_limit(data, true, MOST_MEMORY)),
            Self::Zlib => Box::new(ZlibDecoder::new(data)),
            Self::Zstd => Box::new(Zstd {
                data,
                decoder: FrameDecoder::new(),
            }),
        }
    }
}

/// Unpacks LZMA without a header. `settings` has one byte for its kind, and the size of its
/// window.
pub(crate) fn lzma<'a>(
    data: Box<dyn Read + 'a>,
    settings: [u8; 5],
    size: Option<u64>,
    largest_window: u32,
) -> io::Result<Box<dyn Read + 'a>> {
    let [kind, window @ ..] = settings;
    let window = u32::from_le_bytes(window).min(largest_window);
    // This stands for an unknown size.
    let size = size.unwrap_or(u64::MAX);
    Ok(Box::new(LzmaReader::new_with_props(
        data, size, kind, window, None,
    )?))
}

/// A file for Zstandard can have several parts, but the decoder stops after one.
struct Zstd<R> {
    data: R,
    decoder: FrameDecoder,
}

impl<R: BufRead> Read for Zstd<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            while self.decoder.can_collect() == 0 && !self.decoder.is_finished() {
                let some = BlockDecodingStrategy::UptoBlocks(1);
                (self.decoder.decode_blocks(&mut self.data, some)).map_err(io::Error::other)?;
            }
            let count = self.decoder.read(buffer)?;
            if count > 0 || buffer.is_empty() || self.data.fill_buf()?.is_empty() {
                return Ok(count);
            }
            match self.decoder.reset(&mut self.data) {
                Err(FrameDecoderError::ReadFrameHeaderError(ReadFrameHeaderError::SkipFrame {
                    length,
                    ..
                })) => {
                    let mut notes = (&mut self.data).take(length.into());
                    io::copy(&mut notes, &mut io::sink())?;
                }
                result => result.map_err(io::Error::other)?,
            }
        }
    }
}

/// Where the bytes of a package come from.
pub(crate) enum Source<'a> {
    File(File),
    /// Another package.
    Stream(&'a mut dyn Read),
    Memory(Vec<u8>),
}

pub(crate) trait Seekable: Read + Seek {}
impl<T: Read + Seek> Seekable for T {}

impl<'a> Source<'a> {
    fn read(self) -> Box<dyn BufRead + 'a> {
        match self {
            Self::File(file) => Box::new(BufReader::new(file)),
            Self::Stream(data) => Box::new(BufReader::new(data)),
            Self::Memory(bytes) => Box::new(Cursor::new(bytes)),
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
            Self::Memory(bytes) => Ok(Box::new(Cursor::new(bytes))),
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
        let name = name.to_ascii_lowercase();
        if let Some(compression) = Compression::of(&name) {
            return Some(Self::Tar(compression));
        }
        match name.rsplit_once('.')?.1 {
            "appimage" => Some(Self::AppImage),
            "deb" => Some(Self::Deb),
            "dmg" => Some(Self::Dmg),
            "gem" => Some(Self::Gem),
            "msi" => Some(Self::Msi),
            "rpm" => Some(Self::Rpm),
            "7z" => Some(Self::SevenZip),
            "jar" | "nupkg" | "vsix" | "whl" | "zip" => Some(Self::Zip),
            _ => None,
        }
    }

    pub fn each_file(
        self,
        source: Source<'_>,
        budget: &Budget,
        visit: Visit<'_>,
    ) -> Result<(), Error> {
        match self {
            Self::AppImage => each_in_app_image(source.seek()?, budget, visit),
            Self::Deb => each_in_deb(source.read(), budget, visit),
            Self::Gem => {
                let mut tar = tar::Archive::new(source.read());
                for entry in tar.entries()? {
                    let entry = entry?;
                    if *entry.path()? == *Path::new("data.tar.gz") {
                        let data = Compression::Gzip.unpack(BufReader::new(entry));
                        return each_in_tar(data, budget, visit);
                    }
                }
                Err(Error::Malformed("no data.tar.gz inside".into()))
            }
            Self::Dmg => dmg::each_file(source.seek()?, budget, visit),
            Self::Msi => msi::each_file(source.seek()?, budget, visit),
            Self::Rpm => rpm::each_file(source.read(), budget, visit),
            Self::SevenZip => sevenz::each_file(source.seek()?, budget, visit),
            Self::Tar(compression) => each_in_tar(compression.unpack(source.read()), budget, visit),
            Self::Zip => {
                let mut zip = zip::ZipArchive::new(source.seek()?)?;
                for index in 0..zip.len() {
                    let entry = zip.by_index(index)?;
                    if !entry.is_dir() {
                        let name = PathBuf::from(entry.name()?.into_owned());
                        budget.file()?;
                        // Those from Windows have no permissions. Nobody can start them
                        // after unpacking, either.
                        let executable = entry.unix_mode().is_some_and(is_executable);
                        let is_link = entry.is_symlink();
                        let data = &mut budget.meter(entry);
                        let item = match is_link {
                            true => Item::link(data),
                            false => Item::File {
                                data,
                                executable: Some(executable),
                            },
                        };
                        visit(&name, item);
                        budget.check()?;
                    }
                }
                Ok(())
            }
        }
    }
}

/// An AppImage is a program for Linux, followed by an image with the files.
fn each_in_app_image(
    mut data: Box<dyn Seekable>,
    budget: &Budget,
    visit: Visit<'_>,
) -> Result<(), Error> {
    let mut head = [0; 64];
    data.read_exact(&mut head)?;
    // The program ends with the list of its sections.
    let end = match FileKind::parse(&head[..]) {
        Ok(FileKind::Elf32) => end_of_sections::<elf::FileHeader32<Endianness>>(&head),
        Ok(FileKind::Elf64) => end_of_sections::<elf::FileHeader64<Endianness>>(&head),
        _ => None,
    };
    let end = end.ok_or(Error::Unopened)?;
    data.seek(SeekFrom::Start(0))?;
    visit(
        Path::new(""),
        Item::file(&mut budget.meter((&mut data).take(end))),
    );
    budget.check()?;
    // The report about the program says if there is another kind of image.
    match Squashfs::open(data, end, budget)? {
        Some((mut image, root)) => image.each_file(root, visit),
        None => Ok(()),
    }
}

fn end_of_sections<Elf: FileHeader<Endian = Endianness>>(head: &[u8]) -> Option<u64> {
    let head = Elf::parse(head).ok()?;
    let endian = head.endian().ok()?;
    let size = u64::from(head.e_shentsize(endian)) * u64::from(head.e_shnum(endian));
    head.e_shoff(endian).into().checked_add(size)
}

/// What installs a package for Debian or Ubuntu needs to know about it. The path
/// is that of Debian's own tools.
pub(crate) const CONTROL: &str = "DEBIAN/control";

/// Packages for Debian are archives of the program `ar` with two others inside.
fn each_in_deb(mut data: impl BufRead, budget: &Budget, visit: Visit<'_>) -> Result<(), Error> {
    let bad = || Error::Malformed("not a package for Debian".into());
    let mut magic = [0; 8];
    data.read_exact(&mut magic)?;
    if magic != *b"!<arch>\n" {
        return Err(bad());
    }
    let mut complete = false;
    while !data.fill_buf()?.is_empty() {
        let mut header = [0; 60];
        data.read_exact(&mut header)?;
        let header = str::from_utf8(&header).map_err(|_| bad())?;
        let field = |range| header.get(range).map(str::trim_end).ok_or_else(bad);
        let name = field(0..16)?.trim_end_matches('/');
        let size: u64 = field(48..58)?.parse().map_err(|_| bad())?;
        let mut part = (&mut data).take(size);
        let is_control = name.starts_with("control.tar");
        if is_control || name.starts_with("data.tar") {
            let compression = Compression::of(name).ok_or_else(bad)?;
            let content = compression.unpack(BufReader::new(&mut part));
            each_in_tar(content, budget, &mut |path, data| {
                if !is_control {
                    visit(path, data);
                } else if path.file_name() == Path::new(CONTROL).file_name() {
                    visit(Path::new(CONTROL), data);
                }
            })?;
            complete |= !is_control;
        }
        // Parts begin at even places.
        let rest = part.limit() + size % 2;
        io::copy(&mut (&mut data).take(rest), &mut io::sink())?;
    }
    complete.then_some(()).ok_or_else(bad)
}

fn each_in_tar(data: impl Read, budget: &Budget, visit: Visit<'_>) -> Result<(), Error> {
    let left = Cell::new(u64::MAX);
    let mut tar = tar::Archive::new(Limited {
        data: budget.meter(data),
        left: &left,
    });
    let mut entries = tar.entries()?;
    loop {
        // A name can be as long as a file, and would be in memory as a whole.
        left.set(1 << 20);
        let entry = entries.next();
        left.set(u64::MAX);
        let Some(entry) = entry else {
            return Ok(());
        };
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        let executable = entry.header().mode().ok().map(is_executable);
        // Reading the extensions of anything else would put all of it into memory.
        let sparse = match kind.is_file() {
            true => Sparse::of(&mut entry)?,
            false => None,
        };
        if let Some(mut sparse) = sparse {
            let name = sparse
                .name
                .take()
                .map_or_else(|| entry.path().map(Cow::into_owned), Ok)?;
            budget.file()?;
            let data = &mut sparse.content(&mut entry, budget);
            visit(&name, Item::File { data, executable });
            budget.check()?;
        } else if !kind.is_dir() {
            let name = entry.path()?.into_owned();
            budget.file()?;
            let item = if kind.is_symlink() {
                Item::Link(entry.link_name()?.map(Cow::into_owned))
            } else if kind.is_hard_link() {
                Item::Link(None)
            } else {
                let data = &mut entry;
                Item::File { data, executable }
            };
            visit(&name, item);
        }
        io::copy(&mut entry, &mut io::sink())?;
    }
}

/// Data of which only a part may be read. The budget cannot do this for names, as it also
/// counts packed data: Zstandard reads megabytes before it returns the first byte.
struct Limited<'a, R> {
    data: R,
    left: &'a Cell<u64>,
}

impl<R: Read> Read for Limited<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.data.read(buffer)?;
        self.left.set(self.left.get().saturating_sub(count as u64));
        match self.left.get() {
            0 => Err(io::Error::other(too_much())),
            _ => Ok(count),
        }
    }
}

/// How much a package may contain, together with all packages inside. Some
/// kilobytes can unpack to more than any computer can hold.
pub(crate) struct Budget {
    bytes: Cell<u64>,
    files: Cell<u32>,
    /// What is left for everything that stays in memory until the end.
    memory: Cell<u64>,
}

impl Budget {
    /// For a package of so many bytes. Real ones rarely grow to more than the
    /// tenfold.
    pub fn new(size: u64) -> Self {
        Self {
            bytes: Cell::new((1 << 30) + size.saturating_mul(100)),
            files: Cell::new(1_000_000),
            memory: Cell::new(1 << 28),
        }
    }

    pub fn meter<R: Read>(&self, data: R) -> Metered<'_, R> {
        Metered {
            data,
            budget: self,
            error: None,
        }
    }

    pub fn file(&self) -> Result<(), Error> {
        let left = self.files.get().checked_sub(1);
        self.files.set(left.ok_or_else(too_much)?);
        self.check()
    }

    /// Whether so many bytes can stay in memory. Otherwise, every check fails from now on.
    /// Small packages can contain endless names. LibreOffice needs an eighth.
    pub fn keep(&self, count: usize) -> bool {
        self.memory
            .set(self.memory.get().saturating_sub(count as u64));
        self.memory.get() > 0
    }

    pub fn check(&self) -> Result<(), Error> {
        self.spend(0)
    }

    /// Counts what was unpacked, whether somebody reads it or not.
    pub fn spend(&self, count: usize) -> Result<(), Error> {
        self.bytes
            .set(self.bytes.get().saturating_sub(count as u64));
        if self.bytes.get() == 0 || self.memory.get() == 0 {
            return Err(too_much());
        }
        Ok(())
    }
}

pub(crate) fn cut_off() -> Error {
    Error::Malformed("it ends too early".into())
}

fn too_much() -> Error {
    Error::Malformed("it unpacks to much more than real packages do, so the rest is unread".into())
}

pub(crate) struct Metered<'a, R> {
    data: R,
    budget: &'a Budget,
    /// Some decoders never return if somebody reads on after an error, for example to
    /// get to the next file.
    error: Option<(io::ErrorKind, String)>,
}

impl<R: Read> Read for Metered<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if let Some((kind, text)) = &self.error {
            return Err(io::Error::new(*kind, text.clone()));
        }
        let count = self.data.read(buffer).inspect_err(|e| {
            let error = Some((e.kind(), e.to_string()));
            self.error = error.filter(|(kind, _)| *kind != io::ErrorKind::Interrupted);
        })?;
        self.budget.spend(count).map_err(io::Error::other)?;
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use bzip2::write::BzEncoder;
    use flate2::write::GzEncoder;
    use lzma_rust2::{XzOptions, XzWriter};
    use ruzstd::encoding::{CompressionLevel, compress_to_vec};

    use super::*;

    fn tar_gz(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        for (name, data) in files {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            tar.append_data(&mut header, name, *data).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn reads_all_parts_of_compressed_files() {
        let pack = |compression, text: &[u8]| -> Vec<u8> {
            let written = match compression {
                Compression::Bzip2 => {
                    let mut out = BzEncoder::new(Vec::new(), bzip2::Compression::fast());
                    out.write_all(text).and_then(|()| out.finish())
                }
                Compression::Gzip => {
                    let mut out = GzEncoder::new(Vec::new(), flate2::Compression::fast());
                    out.write_all(text).and_then(|()| out.finish())
                }
                Compression::None => Ok(text.to_vec()),
                Compression::Xz => {
                    let mut out = XzWriter::new(Vec::new(), XzOptions::with_preset(1)).unwrap();
                    out.write_all(text).and_then(|()| out.finish())
                }
                Compression::Deflate | Compression::Zlib => unreachable!(),
                Compression::Zstd => Ok(compress_to_vec(text, CompressionLevel::Fastest)),
            };
            written.unwrap()
        };
        let all = ["a.tar", "a.tar.bz2", "a.TGZ", "a.txz", "a.tar.zst"];
        for name in all {
            let compression = Compression::of(&name.to_ascii_lowercase()).unwrap();
            // Programs that use several processors write files in parts.
            let long = b"b".repeat(100_000);
            let mut data = pack(compression, b"a");
            if let Compression::Zstd = compression {
                data.extend(b"\x50\x2a\x4d\x18\x03\0\0\0abc");
            }
            data.extend(pack(compression, &long));
            let mut text = Vec::new();
            compression
                .unpack(&data[..])
                .read_to_end(&mut text)
                .unwrap();
            assert_eq!(text, [&b"a"[..], &long].concat(), "{name}");

            let half = &data[..data.len() - 5];
            let result = compression.unpack(half).read_to_end(&mut text);
            assert_eq!(result.is_ok(), name == "a.tar", "{name}");
        }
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
        assert_eq!(
            unpack(Archive::Tar(Compression::Gzip), &data, 1 << 23),
            (all.into(), true)
        );
        let (names, complete) = unpack(Archive::Tar(Compression::Gzip), &data, 1 << 21);
        assert_eq!((names.len(), complete), (1, false));

        // The name of a file can be just as large.
        let long = "a".repeat(1 << 21);
        let (names, complete) = unpack(
            Archive::Tar(Compression::Gzip),
            &tar_gz(&[(&long, b"")]),
            1 << 23,
        );
        assert_eq!((names.len(), complete), (0, false));
    }

    #[test]
    fn reads_packages_that_are_unpacked_far_ahead() {
        let content = vec![0; 3 << 20];
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(content.len() as u64);
        tar.append_data(&mut header, "a", &content[..]).unwrap();
        let tar = tar.into_inner().unwrap();
        // Not compressed at all. The last byte stands for a window of 4 MB.
        let mut data = b"\x28\xb5\x2f\xfd\0\x60".to_vec();
        for block in tar.chunks(1 << 17) {
            data.extend(&((block.len() as u32) << 3).to_le_bytes()[..3]);
            data.extend(block);
        }
        data.extend([1, 0, 0]);

        // It is in another package, which counts what is read from it.
        let budget = Budget::new(0);
        let mut names = 0;
        Archive::Tar(Compression::Zstd)
            .each_file(
                Source::Stream(&mut budget.meter(&data[..])),
                &budget,
                &mut |_, _| names += 1,
            )
            .unwrap();
        assert_eq!(names, 1);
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
        let result =
            Archive::Zip.each_file(Source::Stream(&mut &data[..]), &budget, &mut |_, item| {
                if let Item::File { data, .. } = item {
                    read += io::copy(data, &mut io::sink()).unwrap_or(0);
                }
            });
        assert_eq!(read, 10_000);
        assert!(matches!(result, Err(Error::Malformed(_))));
    }
}
