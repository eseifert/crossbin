// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Opens installers that were made with [NSIS], as those of Tauri and electron-builder
//! are. They are a small program, followed by a script in a binary form and the files.
//! Nothing tells where the files go, except for the script.
//!
//! [NSIS]: https://nsis.sourceforge.io

use std::{
    collections::BTreeMap,
    io::{self, Read},
    path::Path,
};

use crate::{
    Error,
    archive::{Budget, Compression, Item, Visit, cut_off, lzma},
};

/// Where the system looks for DLLs.
pub(crate) const SYSTEM_DIR: &str = "$SYSDIR";

const MAGIC: &[u8] = b"\xef\xbe\xad\xdeNullsoftInst";

/// Real scripts need less than a megabyte.
const LARGEST_SCRIPT: usize = 1 << 26;
/// Windows allows only some longer paths.
const LONGEST_TEXT: usize = 1 << 12;
/// The script, with the texts that it shows.
const LARGEST_NOTES: usize = 1 << 21;

/// Commands of the script have a number and six values.
const COMMAND: usize = 7 * 4;
const SET_DIRECTORY: u32 = 11;
const EXTRACT: u32 = 20;
const SET_VARIABLE: u32 = 25;

// The numbers of variables.
const INSTALL_DIRECTORY: usize = 21;
const DIRECTORY: usize = 22;
const OLD_DIRECTORY: usize = 31;

pub(crate) struct Installer {
    script: Vec<u8>,
    /// Where the script ends, in the program or in what is packed there.
    end: usize,
    method: Method,
    /// Where the packed data begins, if everything is packed as a whole.
    whole: Option<usize>,
    /// It should be longer.
    cut_off: bool,
}

#[derive(Clone, Copy)]
enum Method {
    Deflate,
    Lzma,
    None,
}

impl Method {
    fn of(data: &[u8]) -> Self {
        // The settings of LZMA, the size of its window, and a byte that is always 0.
        match data {
            [0x5d, 0, 0, _, _, 0, ..] => Self::Lzma,
            _ => Self::Deflate,
        }
    }

    fn unpack<'a>(self, data: &'a [u8]) -> io::Result<Box<dyn Read + 'a>> {
        /// NSIS uses 8 MB, if nobody asks for more.
        const LARGEST_WINDOW: u32 = 1 << 28;
        match self {
            Self::None => Ok(Box::new(data)),
            Self::Deflate => Ok(Compression::Deflate.unpack(data)),
            Self::Lzma => {
                let (settings, rest) = data
                    .split_first_chunk()
                    .ok_or(io::ErrorKind::UnexpectedEof)?;
                lzma(Box::new(rest), *settings, None, LARGEST_WINDOW)
            }
        }
    }
}

fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..)?.first_chunk()?;
    Some(u32::from_le_bytes(*bytes))
}

/// The highest bit says whether the data is packed. The size follows, and then the data.
const IS_PACKED: u32 = 1 << 31;

/// Looks for an installer in `data`, which is the whole program. `end` is where it would
/// end without the files. Returns `None` if it is another one, or if it cannot be read.
pub(crate) fn read(data: &[u8], end: usize) -> Option<Installer> {
    let rest = data.get(end..)?;
    let magic = memchr::memmem::find(&rest[..rest.len().min(1024)], MAGIC)?;
    let sizes = end + magic + MAGIC.len();
    let size = u32_at(data, sizes)? as usize;
    if size > LARGEST_SCRIPT {
        return None;
    }
    let start = sizes + 8;
    let packed = data.get(start..)?;
    let first = u32_at(packed, 0)?;
    let (method, whole) = if let Method::Lzma = Method::of(packed) {
        (Method::Lzma, Some(start))
    } else if first as usize == size {
        (Method::None, None)
    } else if first & IS_PACKED != 0 {
        (Method::of(&packed[4..]), None)
    } else {
        (Method::Deflate, Some(start))
    };
    let mut script = Vec::new();
    let end = match whole {
        Some(_) => {
            let mut unpacked = method.unpack(packed).ok()?;
            let mut again = [0; 4];
            unpacked.read_exact(&mut again).ok()?;
            if u32::from_le_bytes(again) as usize != size {
                return None;
            }
            unpacked.take(size as u64).read_to_end(&mut script).ok()?;
            4 + size
        }
        None => {
            let length = (first & !IS_PACKED) as usize;
            let content = packed.get(4..)?.get(..length)?;
            let content = method.unpack(content).ok()?;
            content.take(size as u64).read_to_end(&mut script).ok()?;
            start + 4 + length
        }
    };
    // This counts from the number before the magic ones.
    let length = u32_at(data, sizes + 4)? as usize;
    let installer = Installer {
        cut_off: length > rest.len() - magic + 4,
        script,
        end,
        method,
        whole,
    };
    // Other versions may have another kind of script.
    (installer.script.len() == size && installer.parts().is_some()).then_some(installer)
}

/// Where the commands and the texts are in a script.
struct Parts<'a> {
    commands: &'a [u8],
    texts: &'a [u8],
    /// Each letter has two bytes.
    wide: bool,
}

impl Installer {
    fn parts(&self) -> Option<Parts<'_>> {
        // After some settings, there are the places of all parts, and their number of
        // entries. Installers for 64 bits have larger places.
        [8, 12].into_iter().find_map(|size| {
            let place = |part| u32_at(&self.script, 4 + part * size).map(|at| at as usize);
            let (commands, texts, end) = (place(2)?, place(3)?, place(4)?);
            let count = u32_at(&self.script, 4 + 2 * size + size - 4)? as usize;
            let commands = self.script.get(commands..texts)?;
            let texts = self.script.get(texts..end)?;
            (count > 0 && count.checked_mul(COMMAND)? == commands.len()).then_some(())?;
            // The first text is empty.
            let wide = texts.starts_with(&[0, 0]);
            Some(Parts {
                commands,
                texts,
                wide,
            })
        })
    }

    /// Returns the place of each file, and where it goes.
    fn files(&self, budget: &Budget) -> Result<BTreeMap<usize, Vec<String>>, Error> {
        let mut files: BTreeMap<usize, Vec<String>> = BTreeMap::new();
        let Some(parts) = self.parts() else {
            return Ok(files);
        };
        let mut variables = Variables::default();
        for command in parts.commands.as_chunks::<COMMAND>().0 {
            let value = |n: usize| u32_at(command, 4 * n).unwrap_or(0);
            let text = |n, variables: &Variables| parts.text(value(n), variables);
            match value(0) {
                SET_DIRECTORY if value(2) != 0 => {
                    variables.directory = text(1, &variables);
                }
                SET_VARIABLE if value(1) as usize == OLD_DIRECTORY => {
                    variables.old_directory = text(2, &variables);
                }
                EXTRACT => {
                    let mut path = text(2, &variables);
                    if !path.starts_with('$') && !path.contains(':') {
                        path = format!("{}\\{path}", variables.directory);
                    }
                    let path = path.replace('\\', "/");
                    let path = match path.strip_prefix("$INSTDIR/") {
                        Some(path) => path.to_owned(),
                        None => path,
                    };
                    let place = files.entry(value(3) as usize).or_default();
                    if !place.contains(&path) {
                        budget.file()?;
                        if !budget.keep(path.len()) {
                            break;
                        }
                        place.push(path);
                    }
                }
                _ => {}
            }
        }
        budget.check()?;
        Ok(files)
    }

    /// All texts of the script, which tell what else it installs.
    fn notes(&self) -> String {
        let texts = self.parts().map_or(&[][..], |parts| parts.texts);
        let texts = texts.iter().filter(|byte| **byte != 0);
        let texts: Vec<u8> = texts.take(LARGEST_NOTES).copied().collect();
        String::from_utf8_lossy(&texts).into_owned()
    }

    /// `data` is the whole program.
    pub fn each_file(&self, data: &[u8], budget: &Budget, visit: Visit<'_>) -> Result<(), Error> {
        if self.cut_off {
            return Err(cut_off());
        }
        visit(Path::new(""), Item::file(&mut self.notes().as_bytes()));
        let damaged = || Error::Malformed("the files of its installer are damaged".into());
        let mut whole = match self.whole {
            Some(start) => {
                let packed = data.get(start..).ok_or_else(damaged)?;
                let mut unpacked = budget.meter(self.method.unpack(packed)?);
                skip(&mut unpacked, self.end)?;
                Some(unpacked)
            }
            None => None,
        };
        let mut at = 0;
        for (place, paths) in self.files(budget)? {
            let mut each = |data: &mut dyn Read| {
                let mut paths = paths.iter().map(Path::new);
                if let Some(path) = paths.next() {
                    visit(path, Item::file(data));
                }
                // The same file again.
                for path in paths {
                    visit(path, Item::Link(None));
                }
            };
            if let Some(unpacked) = &mut whole {
                skip(unpacked, place.checked_sub(at).ok_or_else(damaged)?)?;
                let mut size = [0; 4];
                unpacked.read_exact(&mut size)?;
                let size = u32::from_le_bytes(size);
                let mut content = unpacked.take(size.into());
                each(&mut content);
                let left = content.limit() as usize;
                skip(unpacked, left)?;
                at = place + 4 + size as usize;
            } else {
                let start = self.end.saturating_add(place);
                let size = u32_at(data, start).ok_or_else(damaged)?;
                let content = data
                    .get(start + 4..)
                    .and_then(|rest| rest.get(..(size & !IS_PACKED) as usize));
                let content = content.ok_or_else(damaged)?;
                let method = match size & IS_PACKED {
                    0 => Method::None,
                    _ => self.method,
                };
                each(&mut budget.meter(method.unpack(content)?));
            }
            budget.check()?;
        }
        Ok(())
    }
}

fn skip(data: &mut impl Read, count: usize) -> io::Result<()> {
    let count = count as u64;
    match io::copy(&mut data.take(count), &mut io::sink())? {
        skipped if skipped == count => Ok(()),
        _ => Err(io::ErrorKind::UnexpectedEof.into()),
    }
}

/// What the script has set so far, as far as it matters.
struct Variables {
    directory: String,
    old_directory: String,
}

impl Default for Variables {
    fn default() -> Self {
        Self {
            directory: "$INSTDIR".into(),
            old_directory: "$INSTDIR".into(),
        }
    }
}

/// What stands for something else in a text, with its number.
enum Code {
    Language,
    Folder,
    Variable,
    /// The next letter is meant as it is.
    Letter,
}

impl Parts<'_> {
    /// Versions before 3 have other codes, and the first version for Unicode, too.
    fn code(&self, letter: u32) -> Option<Code> {
        Some(match (letter, self.wide) {
            (1, _) | (0xff, false) | (0xe003, true) => Code::Language,
            (2, _) | (0xfe, false) | (0xe002, true) => Code::Folder,
            (3, _) | (0xfd, false) | (0xe001, true) => Code::Variable,
            (4, _) | (0xfc, false) | (0xe000, true) => Code::Letter,
            _ => return None,
        })
    }

    fn text(&self, at: u32, variables: &Variables) -> String {
        let size = 1 + usize::from(self.wide);
        let start = (at as usize).saturating_mul(size);
        let letters = self.texts.get(start..).unwrap_or_default();
        let mut letters = letters.chunks_exact(size).map(|letter| match letter {
            [low, high] => u32::from(u16::from_le_bytes([*low, *high])),
            _ => u32::from(letter[0]),
        });
        let mut text = String::new();
        while let Some(letter) = letters.next().filter(|letter| *letter != 0) {
            if text.len() > LONGEST_TEXT {
                break;
            }
            let Some(code) = self.code(letter) else {
                text.push(char::from_u32(letter).unwrap_or(char::REPLACEMENT_CHARACTER));
                continue;
            };
            let Some(first) = letters.next() else {
                break;
            };
            if let Code::Letter = code {
                text.push(char::from_u32(first).unwrap_or(char::REPLACEMENT_CHARACTER));
                continue;
            }
            let (low, high) = match self.wide {
                true => (first & 0xff, first >> 8),
                false => (first, letters.next().unwrap_or(0)),
            };
            match code {
                Code::Variable => {
                    // Seven bits in each byte, as none of them may be 0. The first version
                    // for Unicode has the whole number.
                    let number = match letter {
                        0xe001 => first & 0x7fff,
                        _ => low & 0x7f | (high & 0x7f) << 7,
                    };
                    match number as usize {
                        INSTALL_DIRECTORY => text += "$INSTDIR",
                        DIRECTORY => text += &variables.directory,
                        OLD_DIRECTORY => text += &variables.old_directory,
                        25 => text += "$TEMP",
                        26 => text += "$PLUGINSDIR",
                        // As 7-Zip calls those that the script adds.
                        number => text += &format!("$_{}_", number.saturating_sub(32)),
                    }
                }
                Code::Folder if low == 0x25 => text += SYSTEM_DIR,
                Code::Folder => text += "$FOLDER",
                Code::Language | Code::Letter => text += "$LANGUAGE",
            }
        }
        text
    }
}
