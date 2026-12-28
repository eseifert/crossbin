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
    ) -> Result<Self, Error> {
        let mut limit = Limit::default();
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

    pub fn contains(&self, name: &str) -> bool {
        self.0.binary_search(&hash(name)).is_ok()
    }
}

fn hash(name: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    name.hash(&mut hasher);
    hasher.finish()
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
    pub fn count(&mut self, name: &[u8]) -> Result<(), Error> {
        // Even empty names take time and space.
        self.0 = (self.0.checked_sub(name.len() + 8))
            .ok_or_else(|| Error::Malformed("too many names".into()))?;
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
        let names = Names::collect(["b", "a", ""].into_iter().map(Ok)).ok();
        let has = |name| names.as_ref().is_some_and(|names| names.contains(name));
        assert!(has("a") && has("b") && has("") && !has("c"));
        let damaged = object::elf::FileHeader64::<object::Endianness>::parse(&[][..]);
        assert!(Names::collect([Ok("a"), Err(damaged.unwrap_err())].into_iter()).is_err());
    }

    #[test]
    fn gives_up_on_endless_names() {
        let name = vec![b'x'; 1 << 20];
        let mut limit = Limit::default();
        let read = (0..100).take_while(|_| limit.count(&name).is_ok());
        assert_eq!(read.count(), 63);
    }
}
