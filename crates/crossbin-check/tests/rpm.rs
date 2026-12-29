// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Checks packages for RPM.

mod binaries;

use std::{fs, io::Write, path::Path};

use binaries::elf::File;
use crossbin_check::{Checked, Gap, Options, Severity, Version, check_all};
use flate2::{Compression, write::GzEncoder};

const PROGRAM: u16 = 0o100_755;
const DIRECTORY: u16 = 0o040_755;
const LINK: u16 = 0o120_777;

/// Directory, name, mode, inode and content.
type Entry<'a> = (&'a str, &'a str, u16, u32, Vec<u8>);

/// Name, flags and version, as in the header.
type Requirement<'a> = (&'a str, u32, &'a str);
const EQUAL_OR_NEWER: u32 = 0b1100;
const OLDER: u32 = 0b0010;

/// A list of tags with numbers of so many bytes, or with strings.
#[derive(Default)]
struct Header {
    index: Vec<u8>,
    data: Vec<u8>,
}

impl Header {
    fn tag(&mut self, tag: u32, kind: u32, count: usize, data: &[u8]) {
        for number in [tag, kind, self.data.len() as u32, count as u32] {
            self.index.extend(number.to_be_bytes());
        }
        self.data.extend(data);
        self.data.resize(self.data.len().next_multiple_of(8), 0);
    }

    fn strings<'a>(&mut self, tag: u32, strings: impl Iterator<Item = &'a str>) {
        let strings: Vec<_> = strings.collect();
        let data: String = strings.iter().map(|text| format!("{text}\0")).collect();
        self.tag(tag, 8, strings.len(), data.as_bytes());
    }

    fn numbers<const N: usize>(&mut self, tag: u32, numbers: impl Iterator<Item = [u8; N]>) {
        let numbers: Vec<_> = numbers.collect();
        let kind = [0, 0, 3, 0, 4, 0, 0, 0, 5][N];
        self.tag(tag, kind, numbers.len(), &numbers.concat());
    }

    fn build(&self) -> Vec<u8> {
        let mut bytes = b"\x8e\xad\xe8\x01\0\0\0\0".to_vec();
        bytes.extend((self.index.len() as u32 / 16).to_be_bytes());
        bytes.extend((self.data.len() as u32).to_be_bytes());
        bytes.extend(&self.index);
        bytes.extend(&self.data);
        bytes
    }
}

/// Builds a package of version 4, or one of 6, which has less in its archive.
fn build(version: u8, requires: &[Requirement<'_>], files: &[Entry<'_>]) -> Vec<u8> {
    let mut package = b"\xed\xab\xee\xdb".to_vec();
    package.resize(96, 0);
    let mut signature = Header::default();
    signature.tag(1000, 7, 3, b"abc");
    // Real ones end somewhere, and are filled up to a multiple of 8 bytes.
    signature.data.truncate(3);
    package.extend(signature.build());
    package.resize(package.len().next_multiple_of(8), 0);

    let mut header = Header::default();
    header.numbers(1048, requires.iter().map(|r| r.1.to_be_bytes()));
    header.strings(1049, requires.iter().map(|r| r.0));
    header.strings(1050, requires.iter().map(|r| r.2));
    header.numbers(1030, files.iter().map(|file| file.2.to_be_bytes()));
    header.numbers(1095, files.iter().map(|_| 1_u32.to_be_bytes()));
    header.numbers(1096, files.iter().map(|file| file.3.to_be_bytes()));
    header.numbers(1116, (0..files.len() as u32).map(u32::to_be_bytes));
    header.strings(1117, files.iter().map(|file| file.1));
    header.strings(1118, files.iter().map(|file| file.0));
    let size = |file: &Entry<'_>| {
        // The header has the size for each of several names.
        let same = files.iter().filter(|other| other.3 == file.3);
        same.map(|file| file.4.len()).max().unwrap()
    };
    match version {
        4 => header.numbers(1028, files.iter().map(|f| (size(f) as u32).to_be_bytes())),
        _ => header.numbers(5008, files.iter().map(|f| (size(f) as u64).to_be_bytes())),
    }
    package.extend(header.build());

    let mut archive = Vec::new();
    let fill = |archive: &mut Vec<u8>| archive.resize(archive.len().next_multiple_of(4), 0);
    let mut entry = |index: usize, name: String, mode, inode, content: &[u8]| {
        if version == 4 || name == "TRAILER!!!" {
            let size = content.len();
            let length = name.len() + 1;
            let fields = [inode, u32::from(mode), 0, 0, 1, 0, size as u32];
            archive.extend(b"070701");
            for field in fields.into_iter().chain([0, 0, 0, 0, length as u32, 0]) {
                archive.extend(format!("{field:08x}").bytes());
            }
            archive.extend(format!("{name}\0").bytes());
        } else {
            archive.extend(format!("07070X{index:08x}").bytes());
        }
        fill(&mut archive);
        archive.extend(content);
        fill(&mut archive);
    };
    for (index, (dir, name, mode, inode, content)) in files.iter().enumerate() {
        entry(index, format!(".{dir}{name}"), *mode, *inode, content);
    }
    entry(0, "TRAILER!!!".into(), 0, 0, &[]);
    package.extend(archive);
    package
}

fn check(name: &str, package: &[u8], options: &Options) -> Checked {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(name);
    fs::write(&path, package).unwrap();
    let mut checked = check_all(&path, options);
    for report in &mut checked.reports {
        report.path = report.path.strip_prefix(&path).unwrap().to_owned();
    }
    checked
}

fn app() -> File<'static> {
    File {
        interpreter: "/lib64/ld-linux-x86-64.so.2",
        needed: &["liba.so.1", "libssl.so.3", "libc.so.6"],
        wanted: &[
            ("libc.so.6", "GLIBC_2.34"),
            ("libc.so.6", "GLIBC_ABI_GNU2_TLS"),
            ("libstdc++.so.6", "GLIBCXX_3.4.30"),
        ],
        ..File::default()
    }
}

/// A program with a second name, a link to it, and its library in `place`.
fn files(place: &str) -> Vec<Entry<'_>> {
    let library = File {
        soname: "liba.so.1",
        ..File::default()
    };
    vec![
        ("/opt/", "empty", DIRECTORY, 1, vec![]),
        ("/opt/", "odd", 0o100_644, 2, b"abc".to_vec()),
        ("/usr/bin/", "link", LINK, 3, b"app".to_vec()),
        (place, "liba.so.1", PROGRAM, 4, library.build()),
        ("/usr/bin/", "app", PROGRAM, 5, vec![]),
        ("/usr/bin/", "same", PROGRAM, 5, app().build()),
    ]
}

/// What `rpmbuild` finds out by itself.
const ALL: &[Requirement<'_>] = &[
    ("/bin/sh", 0, ""),
    ("rpmlib(PayloadIsZstd)", 0b1010 | 1 << 24, "5.4.18-1"),
    ("libssl.so.3()(64bit)", 0, ""),
    // The package offers this itself.
    ("liba.so.1()(64bit)", 0, ""),
    ("libc.so.6(GLIBC_2.34)(64bit)", 0, ""),
    ("libc.so.6(GLIBC_ABI_GNU2_TLS)(64bit)", 0, ""),
    ("libstdc++.so.6(GLIBCXX_3.4.30)(64bit)", 0, ""),
];

/// The rules and messages about the program.
fn findings(checked: &Checked) -> Vec<(&'static str, Severity, &str)> {
    assert!(checked.failures.is_empty(), "{:?}", checked.failures);
    let names: Vec<_> = checked.reports.iter().map(|r| r.path.as_path()).collect();
    assert!(names.contains(&Path::new("usr/bin/same")), "{names:?}");
    assert_eq!(names.len(), 2, "{names:?}");
    let findings = checked.reports.iter().flat_map(|report| &report.findings);
    findings
        .map(|f| (f.rule, f.severity, f.message.as_str()))
        .collect()
}

#[test]
fn opens_both_formats() {
    let mut whole = build(4, ALL, &files("/usr/lib64/"));
    for version in [4, 6] {
        let package = build(version, ALL, &files("/usr/lib64/"));
        let checked = check("a.rpm", &package, &Options::default());
        assert_eq!(findings(&checked), [], "{version}");
        assert!(checked.reports.iter().all(|r| r.not_checked.is_empty()));
    }

    let archive = whole.windows(6).position(|bytes| bytes == b"070701");
    let archive = whole.split_off(archive.unwrap());
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(&archive).unwrap();
    let packed = [&whole[..], &gz.finish().unwrap()].concat();
    let checked = check("a.RPM", &packed, &Options::default());
    assert_eq!(findings(&checked), []);

    // The old compression LZMA, for example.
    let unknown = [&whole[..], b"\x5d\0\0\x80\0\xff\xff"].concat();
    let checked = check("a.rpm", &unknown, &Options::default());
    assert_eq!(checked.unopened.len(), 1);
    assert!(checked.reports.is_empty() && checked.failures.is_empty());
}

#[test]
fn believes_the_requirements() {
    let check = |requires: &[Requirement<'_>], place, min_glibc| {
        let options = Options {
            min_glibc,
            ..Options::default()
        };
        check("a.rpm", &build(4, requires, &files(place)), &options)
    };
    let error = Severity::Error;
    let glibc = |text| ("linux-glibc-too-new", error, text);

    // The options are for all systems that have to work, also with older packages.
    let old = check(ALL, "/usr/lib64/", Some(Version::new(2, 28, 0)));
    let message = "needs glibc 2.34, but 2.28 has to work";
    assert_eq!(findings(&old), [glibc(message)]);

    // The system does not look there, whatever the package offers.
    let hidden = check(ALL, "/opt/", None);
    assert_eq!(findings(&hidden), []);
    assert_eq!(hidden.reports[1].not_checked, [Gap::LibraryPath]);

    // Whoever writes the list by hand names packages.
    let names = [
        ("openssl-libs", 0, ""),
        ("glibc", EQUAL_OR_NEWER, "2.31-1"),
        ("glibc", OLDER, "3"),
    ];
    let by_hand = check(&names, "/usr/lib64/", None);
    let found = findings(&by_hand);
    let message = "needs glibc 2.34, but the package only asks for 2.31";
    assert!(found.contains(&glibc(message)), "{found:?}");
    let gap = Gap::DependencyLibraries(["libssl.so.3".to_owned()].into());
    assert!(by_hand.reports[1].not_checked.contains(&gap));

    // Something has to bring the library.
    let alone = check(&[], "/usr/lib64/", None);
    let rules: Vec<_> = findings(&alone).iter().map(|f| f.0).collect();
    assert!(rules.contains(&"linux-missing-library"), "{rules:?}");
}

#[test]
fn survives_damaged_packages() {
    // Other tests damage programs.
    let mut files = files("/usr/lib64/");
    for file in &mut files {
        file.4.truncate(5);
    }
    for version in [4, 6] {
        let good = build(version, &ALL[..3], &files);
        // Behind the last name, there are only zeros.
        for size in 0..good.len() - 3 {
            let checked = check("a.rpm", &good[..size], &Options::default());
            assert!(!checked.failures.is_empty(), "{version}: {size}");
        }
        for place in 0..good.len() {
            let mut bad = good.clone();
            bad[place] ^= 0xff;
            check("a.rpm", &bad, &Options::default());
        }
    }
}
