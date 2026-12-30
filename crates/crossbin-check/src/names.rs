// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The names in a file, of which some have hundreds of thousands.

use std::hash::{DefaultHasher, Hash, Hasher};

use crate::Error;

/// What a library offers. It keeps eight bytes of each name, which is enough to
/// tell whether it has one, and much less than the names themselves.
pub(crate) struct Names(Vec<u64>);

impl Names {
    /// Stops at the first name that is not readable.
    pub fn collect<T: AsRef<[u8]>>(
        names: impl Iterator<Item = Result<T, object::Error>>,
        limit: &mut Limit,
    ) -> Result<Self, Error> {
        let hashes = names.map(|name| {
            let name = name?;
            limit.count(name.as_ref())?;
            Ok(hash(&String::from_utf8_lossy(name.as_ref())))
        });
        let mut hashes = hashes.collect::<Result<Vec<_>, Error>>()?;
        hashes.sort_unstable();
        hashes.shrink_to_fit();
        Ok(Self(hashes))
    }

    pub fn size(&self) -> usize {
        size_of_val(&*self.0)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.0.binary_search(&hash(name)).is_ok()
    }
}

fn hash(name: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish()
}

/// About how much memory a list of names needs.
pub(crate) fn size<'a>(names: impl IntoIterator<Item = &'a String>) -> usize {
    /// Of an allocation.
    const MORE: usize = 16;
    let names = names.into_iter();
    names
        .map(|name| size_of::<String>() + name.len() + MORE)
        .sum()
}

/// Stops at more text than real files have. In a hostile one, a million
/// entries can point to the same endless name.
pub(crate) struct Limit(usize);

impl Default for Limit {
    fn default() -> Self {
        Self(1 << 26)
    }
}

impl Limit {
    /// For everything that is read from one file. The names in real ones are shorter than
    /// the file, but this also counts entries without a name.
    pub fn of(file: &[u8]) -> Self {
        let Self(most) = Self::default();
        Self(most.min(file.len().saturating_mul(4).saturating_add(1 << 16)))
    }

    pub fn count(&mut self, name: &[u8]) -> Result<(), Error> {
        // Even empty names take time and space.
        self.count_work(name.len() + 8)
    }

    pub fn count_work(&mut self, work: usize) -> Result<(), Error> {
        self.0 =
            (self.0.checked_sub(work)).ok_or_else(|| Error::Malformed("too many names".into()))?;
        Ok(())
    }
}

/// Stops at more libraries, or places to look for them, than real files name. Those
/// have less than two hundred, and the time that a check takes grows with the
/// product of both.
pub(crate) fn check_number<T>(list: &[T], what: &str) -> Result<(), Error> {
    const MOST: usize = 2000;
    if list.len() > MOST {
        let message = format!("it names more than {MOST} {what}, as no real file does");
        return Err(Error::Malformed(message));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use object::read::elf::FileHeader as _;

    use super::*;

    #[test]
    fn tells_which_names_it_has() {
        let limit = &mut Limit::default();
        let names = Names::collect(["b", "a", ""].into_iter().map(Ok), limit).ok();
        let has = |name| names.as_ref().is_some_and(|names| names.contains(name));
        assert!(has("a") && has("b") && has("") && !has("c"));
        let damaged = object::elf::FileHeader64::<object::Endianness>::parse(&[][..]);
        let names = [Ok("a"), Err(damaged.unwrap_err())].into_iter();
        assert!(Names::collect(names, limit).is_err());
    }

    #[test]
    fn gives_up_on_endless_names() {
        let name = vec![b'x'; 1 << 20];
        let mut limit = Limit::default();
        let read = (0..100).take_while(|_| limit.count(&name).is_ok());
        assert_eq!(read.count(), 63);
        // Those of a small file end earlier.
        let mut limit = Limit::of(&name);
        let read = (0..100).take_while(|_| limit.count(&name).is_ok());
        assert_eq!(read.count(), 4);
    }
}
