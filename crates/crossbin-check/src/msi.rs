// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Opens installers in the format of Windows, `.msi`. They are compound files with the
//! tables of a database, and the files are in cabinets.
//!
//! How the tables are stored has no public description. This is known from other free
//! programs, such as the crate `msi`: each table is a stream, with one column after the
//! other. Text is a number in a list of all texts.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

use crate::{
    Error,
    archive::{Budget, Item, Seekable, Visit},
    cabinet,
    compound::Compound,
    names::Limit,
};

type File = Compound<Box<dyn Seekable>>;

/// The directories of Windows, where every program finds the DLLs.
pub(crate) const SYSTEM_DIRS: [&str; 2] = ["SystemFolder", "System64Folder"];

/// Directories inside of each other. A damaged one could contain itself.
const DEEPEST: usize = 64;
const LARGEST_NOTES: usize = 1 << 20;

/// Real names are much shorter. In a hostile file, a million rows can have the same
/// endless one.
const LONGEST_NAME: usize = 1 << 10;

/// What an installer says about itself, for the first call of `visit`: the conditions
/// under which it starts, and what it runs.
const NOTES: [(&str, &[&str]); 2] = [
    ("LaunchCondition", &["Condition", "Description"]),
    ("CustomAction", &["Action", "Source", "Target"]),
];

pub(crate) fn each_file(
    data: Box<dyn Seekable>,
    budget: &Budget,
    visit: Visit<'_>,
) -> Result<(), Error> {
    let mut installer = Compound::open(data)?;
    let texts = Texts::read(&mut installer)?;
    let columns = texts.columns(&mut installer)?;
    let mut table = |name| Table::read(&mut installer, &texts, &columns, name);

    let mut notes = String::new();
    for (name, columns) in NOTES {
        let table = table(name)?;
        let all = (0..table.rows).flat_map(|row| columns.iter().map(move |name| (row, name)));
        for (row, column) in all {
            if notes.len() < LARGEST_NOTES {
                notes += table.text(row, column);
                notes += "\n";
            }
        }
    }
    visit(Path::new(""), Item::file(&mut notes.as_bytes()));

    let directories = table("Directory")?;
    let directories: HashMap<_, _> = (0..directories.rows)
        .map(|row| {
            let text = |column| directories.name(row, column);
            let place = (text("Directory_Parent"), text("DefaultDir"));
            (text("Directory"), place)
        })
        .collect();
    let components = table("Component")?;
    let components: HashMap<_, _> = (0..components.rows)
        .map(|row| {
            let text = |column| components.name(row, column);
            (text("Component"), text("Directory_"))
        })
        .collect();
    let files = table("File")?;
    let mut files: HashMap<_, _> = (0..files.rows)
        .map(|row| {
            let text = |column| files.name(row, column);
            (text("File"), (text("Component_"), text("FileName")))
        })
        .collect();
    let media = table("Media")?;
    let cabinets: Vec<_> = (0..media.rows)
        .filter_map(|row| media.name(row, "Cabinet").strip_prefix('#'))
        .collect();

    let mut limit = Limit::default();
    for name in cabinets {
        let Some(stream) = installer.take(&encode(name)) else {
            continue;
        };
        let mut result = Ok(());
        cabinet::each_file(installer.read(&stream)?, budget, &mut |key, data| {
            let file = str::from_utf8(key).ok().and_then(|key| files.remove(key));
            let Some((component, name)) = file.filter(|_| result.is_ok()) else {
                return;
            };
            let directory = components.get(component).copied().unwrap_or_default();
            let path = place(&directories, directory, name);
            result = limit.count(path.as_os_str().as_encoded_bytes());
            if result.is_ok() {
                visit(&path, Item::file(data));
            }
        })?;
        result?;
    }
    // The others are next to the installer.
    match files.is_empty() {
        true => Ok(()),
        false => Err(Error::Unopened),
    }
}

/// Where the installer puts a file. `directories` has the directory above each one, and
/// its name.
fn place<'a>(
    directories: &HashMap<&'a str, (&'a str, &'a str)>,
    mut directory: &'a str,
    file: &'a str,
) -> PathBuf {
    let mut parts = vec![long(file)];
    while let Some((above, name)) = directories.get(directory) {
        // Parts of an installer that come from elsewhere add a number to the name.
        let known = directory.split('.').next().unwrap_or_default();
        if let Some(system) = SYSTEM_DIRS.iter().find(|name| **name == known) {
            parts.push(system);
            break;
        }
        // The first one stands for the disk.
        if above.is_empty() || *above == directory || parts.len() > DEEPEST {
            break;
        }
        parts.push(long(name));
        directory = above;
    }
    // A point stands for the directory above.
    let parts = parts.into_iter().rev().filter(|part| *part != ".");
    parts.collect()
}

/// Names have the form `TARGET:SOURCE`, and both of them `SHORT|LONG`.
fn long(name: &str) -> &str {
    let name = name.split(':').next().unwrap_or_default();
    name.rsplit('|').next().unwrap_or_default()
}

/// The names of streams have two letters in one, so that longer ones fit.
fn encode(name: &str) -> Vec<u16> {
    let value = |unit: u16| {
        let letters = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz._";
        (0..)
            .zip(letters)
            .find_map(|(value, letter)| (u16::from(*letter) == unit).then_some(value))
    };
    let mut units = name.encode_utf16().peekable();
    let mut encoded = Vec::new();
    while let Some(unit) = units.next() {
        let first: Option<u16> = value(unit);
        let second = units
            .peek()
            .and_then(|unit| value(*unit))
            .filter(|_| first.is_some());
        encoded.push(match (first, second) {
            (None, _) => unit,
            (Some(first), None) => 0x4800 + first,
            (Some(first), Some(second)) => {
                units.next();
                0x3800 + first + (second << 6)
            }
        });
    }
    encoded
}

/// The content of a table, which has one more letter in front of its name.
fn stream(installer: &mut File, table: &str) -> Result<Vec<u8>, Error> {
    let name = [vec![0x4840], encode(table)].concat();
    match installer.take(&name) {
        Some(stream) => installer.read_all(&stream),
        // Empty tables have none.
        None => Ok(Vec::new()),
    }
}

/// All texts of the tables.
struct Texts {
    /// Where each one ends. The first is number 0, which stands for nothing.
    ends: Vec<usize>,
    data: String,
    /// So many bytes has the number of a text.
    width: usize,
}

impl Texts {
    fn read(installer: &mut File) -> Result<Self, Error> {
        let sizes = stream(installer, "_StringPool")?;
        let mut data = stream(installer, "_StringData")?;
        let (sizes, _) = sizes.as_chunks();
        let half = |number| ((number & 0xffff) as usize, (number >> 16) as usize);
        let mut sizes = sizes.iter().copied().map(u32::from_le_bytes);
        let (_, flags) = half(sizes.next().ok_or(Error::Unopened)?);
        let mut ends = vec![0];
        let mut end = 0;
        while let Some(entry) = sizes.next() {
            end += match half(entry) {
                // Too long for this number, so the next entry has the size.
                (0, 1..) => sizes.next().ok_or_else(damaged)? as usize,
                (size, _) => size,
            };
            ends.push(end);
        }
        if end != data.len() {
            return Err(damaged());
        }
        if str::from_utf8(&data).is_err() {
            // Names in one of the old encodings.
            let others = data.iter_mut().filter(|byte| !byte.is_ascii());
            others.for_each(|byte| *byte = b'?');
        }
        Ok(Self {
            ends,
            data: String::from_utf8(data).unwrap_or_default(),
            width: if flags & 0x8000 == 0 { 2 } else { 3 },
        })
    }

    fn get(&self, number: usize) -> &str {
        let start = number
            .checked_sub(1)
            .and_then(|before| self.ends.get(before));
        let text = start.zip(self.ends.get(number));
        text.and_then(|(start, end)| self.data.get(*start..*end))
            .unwrap_or_default()
    }

    /// The columns of all tables.
    fn columns(&self, installer: &mut File) -> Result<Vec<Column<'_>>, Error> {
        let names = ["Table", "Number", "Name", "Type"].into_iter();
        let widths = [self.width, 2, self.width, 2];
        let all = Table {
            data: stream(installer, "_Columns")?,
            texts: self,
            columns: names.zip(widths).collect(),
            rows: 0,
        };
        let all = all.count()?;
        let columns = (0..all.rows).map(|row| {
            let kind = all.number(row, "Type");
            Column {
                table: all.text(row, "Table"),
                number: all.number(row, "Number"),
                name: all.text(row, "Name"),
                width: match (kind & 0x800, kind & 0xff) {
                    (0, 4) => 4,
                    (0, _) => 2,
                    _ => self.width,
                },
            }
        });
        Ok(columns.collect())
    }
}

struct Column<'a> {
    table: &'a str,
    number: usize,
    name: &'a str,
    width: usize,
}

struct Table<'a> {
    data: Vec<u8>,
    texts: &'a Texts,
    /// Names and sizes.
    columns: Vec<(&'a str, usize)>,
    rows: usize,
}

impl<'a> Table<'a> {
    fn read(
        installer: &mut File,
        texts: &'a Texts,
        columns: &[Column<'a>],
        name: &str,
    ) -> Result<Self, Error> {
        let mut own: Vec<_> = columns
            .iter()
            .filter(|column| column.table == name)
            .collect();
        own.sort_by_key(|column| column.number);
        let table = Self {
            data: stream(installer, name)?,
            texts,
            columns: own
                .iter()
                .map(|column| (column.name, column.width))
                .collect(),
            rows: 0,
        };
        table.count()
    }

    fn count(self) -> Result<Self, Error> {
        let width: usize = self.columns.iter().map(|(_, width)| width).sum();
        let rows = self.data.len().checked_div(width).unwrap_or_default();
        if rows * width != self.data.len() {
            return Err(damaged());
        }
        Ok(Self { rows, ..self })
    }

    fn number(&self, row: usize, name: &str) -> usize {
        let mut start = 0;
        for (column, width) in &self.columns {
            if *column == name {
                let place = start + row * width;
                let bytes = self.data.get(place..place + width).unwrap_or_default();
                let bytes = bytes.iter().rev();
                return bytes.fold(0, |number, byte| number << 8 | usize::from(*byte));
            }
            start += self.rows * width;
        }
        0
    }

    fn text(&self, row: usize, column: &str) -> &'a str {
        self.texts.get(self.number(row, column))
    }

    /// Leaves out what is too long.
    fn name(&self, row: usize, column: &str) -> &'a str {
        let text = self.text(row, column);
        if text.len() > LONGEST_NAME { "" } else { text }
    }
}

fn damaged() -> Error {
    Error::Malformed("the tables of the installer are damaged".into())
}
