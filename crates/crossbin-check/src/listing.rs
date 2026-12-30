// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What the file systems in disk images have in common: a list of all files, and the
//! pieces of the disk that have their content.

use std::{
    collections::HashMap,
    io::{self, Read, Seek},
    ops::Range,
    path::PathBuf,
};

use crate::{
    Error,
    archive::{Budget, Item, Visit, is_executable},
    dmg::{Disk, damaged},
};

/// Directories inside of each other. A damaged one could contain itself.
const DEEPEST: usize = 64;

/// All files of a disk.
pub(crate) struct Listing {
    /// The number of the directory that contains all others.
    pub root: u64,
    /// Each with the number of the one around it, and its name.
    pub directories: HashMap<u64, (u64, String)>,
    pub files: Vec<File>,
}

pub(crate) struct File {
    /// The number of its directory.
    pub directory: u64,
    pub name: String,
    pub kind: Kind,
    /// The permissions, if there are any. Not every tool writes them.
    pub mode: Option<u16>,
    pub size: u64,
    pub pieces: Vec<Piece>,
    /// Where a link leads to, unless its content says so.
    pub target: Option<String>,
}

#[derive(Clone, Copy)]
pub(crate) enum Kind {
    File,
    Link,
    /// The file system has compressed it in a way of its own.
    Compressed,
}

/// A part of a file, in bytes.
#[derive(Clone)]
pub(crate) struct Piece {
    /// The place on the disk. `None` means that there are only zeros.
    pub place: Option<u64>,
    pub size: u64,
}

impl Kind {
    pub fn of_mode(mode: u16) -> Self {
        match mode & 0o170_000 {
            0o120_000 => Self::Link,
            _ => Self::File,
        }
    }
}

impl Listing {
    pub fn each_file<R: Read + Seek>(
        mut self,
        disk: &mut Disk<'_, R>,
        visit: Visit<'_>,
    ) -> Result<(), Error> {
        let budget = disk.budget;
        // In the order on the disk, no part of the image has to be unpacked twice.
        (self.files).sort_by_key(|file| file.pieces.first().and_then(|piece| piece.place));
        let mut is_complete = true;
        for file in &self.files {
            let path = self.path_of(file)?;
            let data = &mut Content {
                disk,
                left: file.size,
                pieces: file.pieces.iter(),
                piece: 0..0,
                is_hole: false,
            };
            let executable = file.mode.map(|mode| is_executable(mode.into()));
            match (file.kind, &file.target) {
                (Kind::File, _) => visit(&path, Item::File { data, executable }),
                (Kind::Link, Some(to)) => visit(&path, Item::Link(Some(to.into()))),
                (Kind::Link, None) => visit(&path, Item::link(data)),
                (Kind::Compressed, _) => is_complete = false,
            }
            budget.check()?;
        }
        is_complete.then_some(()).ok_or(Error::Unopened)
    }

    fn path_of(&self, file: &File) -> Result<PathBuf, Error> {
        let mut names = vec![&*file.name];
        let mut number = file.directory;
        while number != self.root {
            let directory = self.directories.get(&number);
            let directory = directory.filter(|_| names.len() < DEEPEST);
            let (parent, name) = directory.ok_or_else(|| damaged("a file has no directory"))?;
            names.push(name);
            number = *parent;
        }
        Ok(names.into_iter().rev().collect())
    }
}

/// Counts what stays in memory for a file or directory, and makes its name safe.
pub(crate) fn name(name: &str, budget: &Budget) -> Result<String, Error> {
    budget.file()?;
    budget.keep(size_of::<File>() + size_of::<Piece>() + name.len());
    if ["", ".", ".."].contains(&name) {
        return Err(damaged("a file has no name"));
    }
    // macOS shows the first one as a colon, too.
    Ok(name.replace(['/', '\\'], ":"))
}

struct Content<'f, 'd, 'a, R> {
    disk: &'d mut Disk<'a, R>,
    left: u64,
    pieces: std::slice::Iter<'f, Piece>,
    /// What is left of the current one.
    piece: Range<u64>,
    is_hole: bool,
}

impl<R: Read + Seek> Read for Content<'_, '_, '_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 || buffer.is_empty() {
            return Ok(0);
        }
        while self.piece.is_empty() {
            let next = self.pieces.next();
            let next = next.ok_or_else(|| io::Error::other(damaged("a file ends too early")))?;
            let start = next.place.unwrap_or(0);
            self.piece = start..start.saturating_add(next.size);
            self.is_hole = next.place.is_none();
        }
        let most = self.left.min(self.piece.end - self.piece.start);
        let count = most.min(buffer.len() as u64) as usize;
        let buffer = &mut buffer[..count];
        let read = match self.is_hole {
            true => {
                buffer.fill(0);
                self.disk.budget.spend(count)
            }
            false => self.disk.read(self.piece.start, buffer),
        };
        read.map_err(io::Error::other)?;
        self.piece.start += count as u64;
        self.left -= count as u64;
        Ok(count)
    }
}
