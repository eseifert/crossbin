// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

use std::{fmt, str::FromStr};

use serde::Serialize;

/// An operating system version such as `10.0.17763` or `11.0`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    /// `10` in `10.0.17763`.
    pub major: u32,
    /// `0` in `10.0.17763`.
    pub minor: u32,
    /// `17763` in `10.0.17763`, which Windows calls the build.
    pub patch: u32,
}

impl Version {
    /// Puts the three parts together.
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.major, self.minor)?;
        if self.patch != 0 {
            write!(f, ".{}", self.patch)?;
        }
        Ok(())
    }
}

impl Serialize for Version {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl FromStr for Version {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let mut parts = [0; 3];
        for (index, part) in text.split('.').enumerate() {
            let slot = parts
                .get_mut(index)
                .ok_or_else(|| format!("`{text}` has more than three parts"))?;
            *slot = part
                .parse()
                .map_err(|_| format!("`{text}` is not a version like 10.0.17763"))?;
        }
        let [major, minor, patch] = parts;
        Ok(Self::new(major, minor, patch))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_numerically() {
        let parse = |s: &str| s.parse::<Version>().unwrap();
        assert!(parse("6.1") < parse("10.0"));
        assert!(parse("10.0.9") < parse("10.0.10240"));
        assert_eq!(parse("11"), parse("11.0.0"));
        assert_eq!(parse("10.0.17763").to_string(), "10.0.17763");
    }

    #[test]
    fn rejects_nonsense() {
        for text in ["", "ten", "10.", "1.2.3.4", "-1"] {
            assert!(text.parse::<Version>().is_err(), "{text}");
        }
    }
}
