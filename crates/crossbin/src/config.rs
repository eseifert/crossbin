// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The file `crossbin.toml`, in which a project says what its releases have to do.

use std::{
    fmt,
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

use crossbin_check::Version;
use serde::{Deserialize, Deserializer, de};

use crate::{accept::Exception, contains::System};

const NAME: &str = "crossbin.toml";

/// More than anybody writes. The file can be a link to something endless.
const LARGEST: u64 = 1 << 20;

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case", default)]
pub struct Config {
    /// Where it was read from. `None` if there is no such file.
    #[serde(skip)]
    pub path: Option<PathBuf>,
    #[serde(deserialize_with = "version")]
    pub min_windows: Option<Version>,
    #[serde(deserialize_with = "version")]
    pub min_macos: Option<Version>,
    #[serde(deserialize_with = "version")]
    pub min_glibc: Option<Version>,
    /// The systems for which a release has to have something.
    pub contains: Vec<System>,
    pub accept: Vec<Exception>,
}

impl Config {
    /// Reads the file that the user names, or else the one in the current directory,
    /// if there is one. Never the one in a directory that is checked: strangers could
    /// hide problems with it.
    pub fn load(path: Option<&Path>) -> Result<Self, String> {
        let read = |path: &Path| -> io::Result<String> {
            let mut text = String::new();
            let file = File::open(path)?;
            file.take(LARGEST).read_to_string(&mut text)?;
            Ok(text)
        };
        let is_given = path.is_some();
        let path = path.unwrap_or(Path::new(NAME));
        let text = match read(path) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound && !is_given => {
                return Ok(Self::default());
            }
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        let config: Self = toml::from_str(&text).map_err(|e| {
            let line = e.span().and_then(|span| text.get(..span.start));
            let line = line.map_or(1, |before| before.matches('\n').count() + 1);
            format!("{}, line {line}: {}", path.display(), e.message())
        })?;
        Ok(Self {
            path: Some(path.to_owned()),
            ..config
        })
    }
}

impl Config {
    /// Says which version a check takes for granted, and why. `None` if an option
    /// names it.
    pub fn origin(
        &self,
        given: Option<Version>,
        configured: Option<Version>,
        text: impl Fn(Version) -> String,
        default: Option<&str>,
    ) -> Option<String> {
        match (given, configured, &self.path) {
            (Some(_), ..) => None,
            (_, Some(version), Some(path)) => {
                Some(format!("{} ({})", text(version), path.display()))
            }
            _ => default.map(str::to_owned),
        }
    }
}

fn version<'de, D: Deserializer<'de>>(value: D) -> Result<Option<Version>, D::Error> {
    struct Visitor;
    impl de::Visitor<'_> for Visitor {
        type Value = Version;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a version in quotes, such as \"11.0\"")
        }

        fn visit_str<E: de::Error>(self, text: &str) -> Result<Version, E> {
            text.parse().map_err(E::custom)
        }
    }
    value.deserialize_str(Visitor).map(Some)
}
