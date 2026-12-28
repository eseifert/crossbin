// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Programs that load libraries from packages, and what they bring along.

use std::{fmt, path::Path};

use crate::windows::versioned;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Host {
    Java,
    Node,
    Php,
    Python,
    Ruby,
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl Host {
    /// Judges by the kind of package.
    pub fn of_package(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "gem" => Some(Self::Ruby),
            // Extensions of Visual Studio Code.
            "vsix" => Some(Self::Node),
            "jar" => Some(Self::Java),
            "whl" => Some(Self::Python),
            _ => None,
        }
    }

    /// Libraries that call their host by its DLL can only be loaded by it.
    pub fn of_dll(dll: &str) -> Option<Self> {
        if dll == "node.exe" {
            // Electron and others have it built in, under another name.
            Some(Self::Node)
        } else if versioned(dll, "python", &["", "t"]) {
            Some(Self::Python)
        } else if versioned(dll, "php", &["", "ts"]) {
            Some(Self::Php)
        } else if dll.contains("-ruby") && dll.ends_with(".dll") {
            Some(Self::Ruby)
        } else {
            None
        }
    }

    /// Libraries that name one of these on Linux are loaded by it.
    pub fn brings_so(library: &str) -> bool {
        let hosts = ["libpython", "libruby", "libphp"];
        hosts.iter().any(|host| library.starts_with(host))
            || ["libjava.so", "libjawt.so", "libjvm.so"].contains(&library)
    }

    /// Whether the DLL is in the process before the library is loaded, or next
    /// to the program.
    pub fn provides(self, dll: &str) -> bool {
        // Those of Visual Studio 2015 and later have kept the number 140.
        let current_runtime = ["vcruntime140.dll", "vcruntime140_1.dll"].contains(&dll);
        Self::of_dll(dll) == Some(self)
            || match self {
                Self::Java => {
                    current_runtime
                        || ["msvcp140.dll", "jvm.dll", "java.dll", "jawt.dll"].contains(&dll)
                }
                // Does not start without the redistributable.
                Self::Php => current_runtime || dll == "msvcp140.dll",
                Self::Python => current_runtime,
                // Node has the runtime built in, and Ruby is compiled with MinGW.
                Self::Node | Self::Ruby => false,
            }
    }
}
