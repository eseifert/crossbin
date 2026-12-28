// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The names in a file, of which some have hundreds of thousands.

use crate::Error;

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
