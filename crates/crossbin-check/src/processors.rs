// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! What the names of downloads say about the processor.

use std::collections::BTreeSet;

use crate::{Binary, Facts, Finding, Severity, linux, macos, package::Package, windows};

/// The processors that a file name promises, as in [`crate::Identity::arches`]. Empty if
/// that is not clear.
///
/// Many names are not: `win32` and `win64` often stand for Windows on any processor,
/// `linux64` can be arm64, and `arm` can be both kinds of it. Tools that make programs
/// for another processor start with its name, as `aarch64-linux-gnu-ld` does.
fn promised(name: &str) -> BTreeSet<&'static str> {
    /// These run on one processor and work for another, and the name often has only one
    /// of them.
    const FOR_OTHERS: [&str; 9] = [
        "binutils",
        "cross",
        "eabi",
        "elf",
        "emulator",
        "gcc",
        "gdb",
        "qemu",
        "toolchain",
    ];
    let mut name = name.to_ascii_lowercase();
    for (long, short) in [
        ("x86_64", "x64"),
        ("x86-64", "x64"),
        ("aarch_64", "arm64"),
        ("apple-silicon", "arm64"),
        ("apple_silicon", "arm64"),
    ] {
        name = name.replace(long, short);
    }
    let words = || name.split(|c: char| !c.is_ascii_alphanumeric());
    let starts_with_it = words().take(1).any(|word| !processors(word).is_empty());
    if starts_with_it || words().any(|word| FOR_OTHERS.contains(&word)) {
        return BTreeSet::new();
    }
    words().flat_map(processors).copied().collect()
}

/// Those that a word stands for.
fn processors(word: &str) -> &'static [&'static str] {
    match word {
        "amd64" | "intel64" | "x64" => &["x86_64"],
        "aarch64" | "arm64" | "arm64v8" => &["arm64"],
        "i386" | "i486" | "i586" | "i686" | "ia32" => &["i386"],
        // Some mean all that Intel has made, in contrast to ARM.
        "intel" | "x86" => &["i386", "x86_64"],
        "armeabi" | "armhf" | "armv6" | "armv6l" | "armv7" | "armv7l" => &["arm"],
        "loong64" | "loongarch64" => &["loongarch64"],
        "powerpc64le" | "ppc64el" | "ppc64le" => &["ppc64le"],
        "riscv64" | "riscv64gc" => &["riscv64"],
        "s390x" => &["s390x"],
        _ => &[],
    }
}

/// The names of the files and packages that promise another processor than they have.
pub(crate) struct Misleading<'a> {
    /// That of the package, with what it promises.
    package: Option<(&'a str, BTreeSet<&'static str>)>,
    /// Libraries do not matter then. Compilers bring them for several processors.
    has_programs: bool,
}

impl<'a> Misleading<'a> {
    pub fn of(package: &'a Package) -> Self {
        let binaries = &package.binaries;
        let has_programs = binaries.iter().any(Binary::is_program);
        let name = package.name.as_deref().and_then(|name| {
            let promised = promised(name);
            // Many packages have programs for other processors as well.
            let is_kept = binaries
                .iter()
                .filter(|binary| binary.is_program() || !has_programs)
                .any(|binary| is_for(binary, &promised) || is_open(binary));
            (!promised.is_empty() && !is_kept).then_some((name, promised))
        });
        Self {
            package: name,
            has_programs,
        }
    }

    pub fn check(&self, binary: &Binary) -> Option<Finding> {
        if is_open(binary) {
            return None;
        }
        let own = binary.path.file_name().and_then(|name| name.to_str());
        let own = own.map(|name| (name, promised(name)));
        let own = own.filter(|(_, promised)| {
            // `libvulkan_intel.so` is a driver, and also exists for arm64.
            let is_clear = promised.len() == 1 || (binary.is_program() && !promised.is_empty());
            is_clear && !is_for(binary, promised)
        });
        let package = self.package.as_ref();
        let package = package.filter(|_| binary.is_program() || !self.has_programs);
        let (name, promised) = package.or(own.as_ref())?;
        let promised: Vec<_> = promised.iter().copied().collect();
        let arches = binary.identity.arches.join(" and ");
        Some(Finding {
            rule: match &binary.facts {
                Facts::Windows(_) => windows::MISLEADING_NAME,
                Facts::MacOs(_) => macos::MISLEADING_NAME,
                Facts::Linux(_) => linux::MISLEADING_NAME,
            },
            severity: Severity::Warning,
            arch: None,
            message: format!(
                "is for {arches}, but the name promises {}: {name}",
                promised.join(" or ")
            ),
            functions: Vec::new(),
            help: Some("publish what was built for the promised processor, or correct the name"),
            fix: None,
        })
    }
}

fn is_for(binary: &Binary, promised: &BTreeSet<&str>) -> bool {
    let mut arches = binary.identity.arches.iter();
    arches.any(|arch| promised.contains(&**arch))
}

/// Whether the file may work with other processors than the one that it names.
fn is_open(binary: &Binary) -> bool {
    let Facts::Windows(facts) = &binary.facts else {
        return false;
    };
    // Windows runs programs for 32 bits on every processor. Those for .NET that work with
    // any look the same, and so do many installers. Libraries for .NET on Linux and macOS
    // have numbers of their own for the processor.
    let mut arches = binary.identity.arches.iter();
    facts.hybrid || facts.packed.is_some() || arches.any(|arch| arch == "i386" || arch == "unknown")
}
