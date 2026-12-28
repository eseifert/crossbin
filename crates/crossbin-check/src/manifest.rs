// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Manifests of Windows. That of a program names assemblies, and that of an
//! assembly names its DLLs, which are in a directory that Windows does not
//! search otherwise.

/// Larger files are something else.
pub(crate) const LARGEST: u64 = 1 << 20;

/// All names are in lower case, as Windows ignores the difference.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Manifest {
    /// Assemblies that have to be there.
    pub needs: Vec<String>,
    /// The DLLs, if this is the manifest of an assembly.
    pub files: Vec<String>,
}

impl Manifest {
    /// Looks only for the few elements above, and ignores everything that it
    /// does not understand.
    pub fn parse(xml: &[u8]) -> Self {
        let text = String::from_utf8_lossy(xml).to_ascii_lowercase();
        let mut manifest = Self::default();
        let mut optional = false;
        let mut depends = false;
        for tag in tags(&text) {
            let value = |key| attribute(tag.attributes, key);
            match tag.name {
                "dependency" => optional = value("optional") == Some("yes"),
                // With this attribute, it is a list for an installer of .NET.
                "dependentassembly" => {
                    depends = !tag.closing && value("dependencytype").is_none();
                }
                "assemblyidentity" if depends && !optional => {
                    // Those for one language are in yet another directory.
                    let language = value("language").unwrap_or("*");
                    if ["*", "", "neutral"].contains(&language) {
                        manifest.needs.extend(value("name").map(str::to_owned));
                    }
                }
                "file" => manifest.files.extend(value("name").map(str::to_owned)),
                _ => {}
            }
        }
        manifest
    }
}

struct Tag<'a> {
    /// Without the namespace.
    name: &'a str,
    attributes: &'a str,
    /// Such as `</file>`.
    closing: bool,
}

fn tags(text: &str) -> impl Iterator<Item = Tag<'_>> {
    let mut rest = text;
    std::iter::from_fn(move || {
        loop {
            rest = rest.split_once('<')?.1;
            if let Some(comment) = rest.strip_prefix("!--") {
                rest = comment.split_once("-->")?.1;
                continue;
            }
            let (tag, after) = rest.split_once('>')?;
            rest = after;
            let end = tag.find([' ', '\t', '\r', '\n', '/']).unwrap_or(tag.len());
            let (closing, name, attributes) = match tag.strip_prefix('/') {
                Some(name) => (true, name, ""),
                None => (false, &tag[..end], &tag[end..]),
            };
            return Some(Tag {
                name: name.rsplit(':').next()?.trim(),
                attributes,
                closing,
            });
        }
    })
}

fn attribute<'a>(attributes: &'a str, key: &str) -> Option<&'a str> {
    let mut rest = attributes;
    loop {
        let (name, after) = rest.split_once('=')?;
        let after = after.trim_start();
        let quote = after.chars().next().filter(|c| ['"', '\''].contains(c))?;
        let (value, next) = after[1..].split_once(quote)?;
        if name.trim() == key {
            return Some(value.trim());
        }
        rest = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_what_a_program_needs() {
        let xml = br#"<?xml version="1.0"?>
            <asmv1:assembly xmlns:asmv1="urn:schemas-microsoft-com:asm.v1">
              <assemblyIdentity name="Tool" version="1.0.0.0"/>
              <!-- <dependentAssembly><assemblyIdentity name="old"/></dependentAssembly> -->
              <asmv1:dependency><asmv1:dependentAssembly>
                <asmv1:assemblyIdentity type='win32' name = 'Tool.Shared' language="*"
                  version="1.0.0.0"/>
              </asmv1:dependentAssembly></asmv1:dependency>
              <dependency optional="yes"><dependentAssembly>
                <assemblyIdentity name="extra"/>
              </dependentAssembly></dependency>
              <dependency><dependentAssembly>
                <assemblyIdentity name="texts" language="de-DE"/>
              </dependentAssembly></dependency>
              <dependency><dependentAssembly dependencyType="install">
                <assemblyIdentity name="system.data"/>
              </dependentAssembly></dependency>
              <assemblyIdentity name="outside"/>
            </asmv1:assembly>"#;
        let manifest = Manifest::parse(xml);
        assert_eq!(manifest.needs, ["tool.shared"]);
        assert_eq!(manifest.files, [""; 0]);
    }

    #[test]
    fn finds_the_files_of_an_assembly() {
        let xml = br#"<assembly><file name="A.dll" hash="1"/><file hash="2" name="b.dll">
            </file></assembly>"#;
        assert_eq!(Manifest::parse(xml).files, ["a.dll", "b.dll"]);
    }

    #[test]
    fn survives_nonsense() {
        for xml in [
            "",
            "<",
            "<file name",
            "<file name=>",
            "<file name=\"",
            "<!--",
            "</>",
            "<a:",
        ] {
            assert_eq!(
                Manifest::parse(xml.as_bytes()),
                Manifest::default(),
                "{xml}"
            );
        }
    }
}
