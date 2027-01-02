// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Builds binaries that contain just the headers under test.

// Not every test needs everything here.
#![allow(dead_code)]

pub mod pe {
    /// A 64-bit Windows program with one section that holds its import table.
    pub fn build(imports: &[(&str, &[&str])], subsystem: (u16, u16)) -> Vec<u8> {
        const RVA: u32 = 0x1000;
        // Descriptors first, then per DLL: its name, the thunks, the function names.
        let mut section = vec![0; 20 * (imports.len() + 1)];
        for (index, (dll, functions)) in imports.iter().enumerate() {
            let name = RVA + section.len() as u32;
            section.extend(dll.bytes().chain([0]));
            section.resize(section.len().next_multiple_of(8), 0);
            let thunks = section.len();
            section.resize(thunks + 8 * (functions.len() + 1), 0);
            for (slot, function) in functions.iter().enumerate() {
                let address = u64::from(RVA) + section.len() as u64;
                section[thunks + 8 * slot..][..8].copy_from_slice(&address.to_le_bytes());
                section.extend([0, 0]);
                section.extend(function.bytes().chain([0]));
            }
            let thunks = RVA + thunks as u32;
            let descriptor = &mut section[20 * index..][..20];
            descriptor[0..4].copy_from_slice(&thunks.to_le_bytes());
            descriptor[12..16].copy_from_slice(&name.to_le_bytes());
            descriptor[16..20].copy_from_slice(&thunks.to_le_bytes());
        }

        let mut file = vec![0; 0x400];
        let mut put = |at: usize, bytes: &[u8]| file[at..at + bytes.len()].copy_from_slice(bytes);
        put(0, b"MZ");
        put(0x3c, &0x40u32.to_le_bytes());
        put(0x40, b"PE\0\0");
        put(0x44, &0x8664u16.to_le_bytes()); // machine
        put(0x46, &1u16.to_le_bytes()); // sections
        put(0x54, &240u16.to_le_bytes()); // size of the optional header
        put(0x56, &0x22u16.to_le_bytes()); // executable, large addresses
        let optional = 0x58;
        put(optional, &0x20bu16.to_le_bytes());
        put(optional + 32, &0x1000u32.to_le_bytes()); // section alignment
        put(optional + 36, &0x200u32.to_le_bytes()); // file alignment
        put(optional + 48, &subsystem.0.to_le_bytes());
        put(optional + 50, &subsystem.1.to_le_bytes());
        put(optional + 108, &16u32.to_le_bytes()); // data directories
        put(optional + 120, &RVA.to_le_bytes()); // import table
        put(optional + 124, &(section.len() as u32).to_le_bytes());
        let header = optional + 240;
        put(header, b".idata");
        put(header + 8, &(section.len() as u32).to_le_bytes());
        put(header + 12, &RVA.to_le_bytes());
        put(header + 16, &(section.len() as u32).to_le_bytes());
        put(header + 20, &0x400u32.to_le_bytes());
        file.extend(section);
        file
    }

    /// Adds a table of functions that others can use.
    pub fn export(mut file: Vec<u8>, functions: &[&str]) -> Vec<u8> {
        const SECTION: usize = 0x400;
        let table = 0x1000 + (file.len() - SECTION) as u32;
        let count = functions.len() as u32;
        // Addresses of the functions, addresses of the names, numbers, names.
        let start = table + 40;
        let [pointers, numbers] = [start + 4 * count, start + 8 * count];
        let words = [0, 0, 0, table, 1, count, count, start, pointers, numbers];
        file.extend(words.map(u32::to_le_bytes).as_flattened());
        file.extend(functions.iter().flat_map(|_| 0x1000_u32.to_le_bytes()));
        let mut name = numbers + 2 * count;
        for function in functions {
            file.extend(name.to_le_bytes());
            name += function.len() as u32 + 1;
        }
        file.extend((0..count as u16).flat_map(u16::to_le_bytes));
        file.extend(functions.iter().flat_map(|name| name.bytes().chain([0])));
        let size = (file.len() - SECTION) as u32;
        for (at, value) in [
            (0x58 + 112, table),
            (0x58 + 116, name - table),
            (0x58 + 240 + 8, size),
            (0x58 + 240 + 16, size),
        ] {
            file[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        file
    }

    /// Moves the name of the first DLL into a section of its own.
    pub fn move_name(mut file: Vec<u8>, name: &str) -> Vec<u8> {
        const RVA: u32 = 0x10_0000;
        let start = file.len() as u32;
        let size = name.len() as u32 + 1;
        file.extend(name.bytes().chain([0]));
        file[0x46] = 2;
        file[0x40c..0x410].copy_from_slice(&RVA.to_le_bytes());
        let header = [size, RVA, size, start].map(u32::to_le_bytes);
        file[0x58 + 240 + 48..][..16].copy_from_slice(header.as_flattened());
        file
    }

    /// Adds a manifest that asks for these assemblies. Windows takes number 1 for
    /// programs, and 2 for libraries.
    pub fn with_manifest(mut file: Vec<u8>, number: u32, assemblies: &[&str]) -> Vec<u8> {
        let dependency = |name| {
            format!(
                "<dependency><dependentAssembly><assemblyIdentity name=\"{name}\"/>\
                 </dependentAssembly></dependency>"
            )
        };
        let xml: String = assemblies.iter().map(dependency).collect();
        let start = 0x1000 + (file.len() - 0x400) as u32;
        // Three directories with one entry each: the kind, the number, the language.
        for (id, next) in [(24, 0x8000_0018), (number, 0x8000_0030), (0, 72)] {
            file.extend([0; 14]);
            file.extend([1, 0]);
            file.extend([id, next].map(u32::to_le_bytes).as_flattened());
        }
        let entry = [start + 88, xml.len() as u32, 0, 0];
        file.extend(entry.map(u32::to_le_bytes).as_flattened());
        file.extend(xml.bytes());
        let size = (file.len() - 0x400) as u32;
        for (at, value) in [
            (0x58 + 112 + 16, start),
            (0x58 + 112 + 20, 88),
            (0x58 + 240 + 8, size),
            (0x58 + 240 + 16, size),
        ] {
            file[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        file
    }

    /// Adds the note that the file is for ARM processors as well. It lies in the
    /// section, after everything else.
    pub fn hybrid(mut file: Vec<u8>) -> Vec<u8> {
        let start = 0x1000 + (file.len() - 0x400) as u32;
        file.extend([1; 208]);
        let size = (file.len() - 0x400) as u32;
        for (at, value) in [
            (0x58 + 112 + 80, start),
            (0x58 + 112 + 84, 208),
            (0x58 + 240 + 8, size),
            (0x58 + 240 + 16, size),
        ] {
            file[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        file
    }

    /// The same for an ARM processor.
    pub fn for_arm(mut file: Vec<u8>) -> Vec<u8> {
        file[0x44..0x46].copy_from_slice(&0xaa64_u16.to_le_bytes());
        file
    }

    /// Like a program, but marked as a DLL.
    pub fn library(imports: &[&str]) -> Vec<u8> {
        let imports: Vec<(&str, &[&str])> = imports.iter().map(|dll| (*dll, &[][..])).collect();
        let mut file = build(&imports, (6, 0));
        file[0x57] = 0x20;
        file
    }
}

pub mod macho {
    pub const X86_64: u32 = 0x0100_0007;
    pub const ARM64: u32 = 0x0100_000c;
    pub const ID_DYLIB: u32 = 0xd;
    pub const LOAD_DYLIB: u32 = 0xc;
    pub const LOAD_WEAK_DYLIB: u32 = 0x8000_0018;
    pub const REEXPORT_DYLIB: u32 = 0x8000_001f;
    pub const RPATH: u32 = 0x8000_001c;

    fn command(id: u32, body: &[u8]) -> Vec<u8> {
        let size = (8 + body.len()).next_multiple_of(8);
        let mut bytes = [id.to_le_bytes(), (size as u32).to_le_bytes()].concat();
        bytes.extend(body);
        bytes.resize(size, 0);
        bytes
    }

    pub fn min_version(major: u32) -> Vec<u8> {
        versions(major, 99)
    }

    /// The oldest macOS version and that of the SDK.
    pub fn versions(major: u32, sdk: u32) -> Vec<u8> {
        for_platform(1, major, sdk)
    }

    /// The same for another system of Apple.
    pub fn for_platform(platform: u32, major: u32, sdk: u32) -> Vec<u8> {
        let words = [platform, major << 16, sdk << 16, 0].map(u32::to_le_bytes);
        command(0x32, words.as_flattened())
    }

    /// A command that refers to an empty signature.
    pub fn signature() -> Vec<u8> {
        command(0x1d, &[0; 8])
    }

    /// What `build` makes, with a signature that has these flags, this team and these
    /// entitlements.
    pub fn signed(
        build: fn(u32, &[Vec<u8>]) -> Vec<u8>,
        cpu: u32,
        commands: &[Vec<u8>],
        (flags, team, entitlements): (u32, &str, &str),
    ) -> Vec<u8> {
        // The header, then an old version of the entry with a team, and no hashes.
        let texts = format!("name\0{team}\0");
        let team_place = if team.is_empty() { 0 } else { 52 + 5 };
        let length = 52 + texts.len() as u32;
        let old_hash = 20 << 24 | 1 << 16;
        let words = [
            0xfade_0c02,
            length,
            0x20200,
            flags,
            length,
            52,
            0,
            0,
            0,
            old_hash,
            0,
            0,
            team_place,
        ];
        let mut directory = words.map(u32::to_be_bytes).as_flattened().to_vec();
        directory.extend(texts.bytes());
        let mut rights = [0xfade_7171, 8 + entitlements.len() as u32]
            .map(u32::to_be_bytes)
            .as_flattened()
            .to_vec();
        rights.extend(entitlements.bytes());
        let size = (28 + directory.len() + rights.len()) as u32;
        let words = [0xfade_0cc0, size, 2, 0, 28, 5, 28 + directory.len() as u32];
        let index = words.map(u32::to_be_bytes);

        let place = build(cpu, &[commands, &[signature()]].concat()).len() as u32;
        let command = command(0x1d, [place, size].map(u32::to_le_bytes).as_flattened());
        let mut file = build(cpu, &[commands, &[command]].concat());
        file.extend(index.as_flattened());
        file.extend(directory);
        file.extend(rights);
        file
    }

    /// A command that carries a path at the given offset.
    pub fn path(id: u32, path: &str) -> Vec<u8> {
        let offset: u32 = if id == RPATH { 12 } else { 24 };
        let mut body = offset.to_le_bytes().to_vec();
        body.resize(offset as usize - 8, 0);
        body.extend(path.bytes().chain([0]));
        command(id, &body)
    }

    pub fn build(cpu: u32, commands: &[Vec<u8>]) -> Vec<u8> {
        let size: usize = commands.iter().map(Vec::len).sum();
        let words = [
            0xfeed_facf,
            cpu,
            0,
            2,
            commands.len() as u32,
            size as u32,
            0,
            0,
        ];
        let mut file = words.map(u32::to_le_bytes).as_flattened().to_vec();
        commands.iter().for_each(|c| file.extend(c));
        file
    }

    /// Like a program, but marked as a library.
    pub fn library(cpu: u32, commands: &[Vec<u8>]) -> Vec<u8> {
        of_kind(6, cpu, commands)
    }

    /// A library or program with symbols. `needs` has the number of the library,
    /// counted from 1, and the name.
    pub fn with_symbols(mut file: Vec<u8>, needs: &[(u8, &str)], exports: &[&str]) -> Vec<u8> {
        let symbols = file.len() + 24 + 16;
        let strings = symbols + 16 * needs.len();
        let mut entries = Vec::new();
        let mut names = vec![0];
        for (library, name) in needs {
            entries.extend((names.len() as u32).to_le_bytes());
            entries.extend([1, 0, 0, *library]);
            entries.extend([0; 8]);
            names.extend(name.bytes().chain([0]));
        }
        // A tree with all names below the root. Each leaf takes four bytes.
        let mut offset = 2 + exports.iter().map(|name| name.len() + 3).sum::<usize>();
        let mut tree = vec![0, exports.len() as u8];
        for name in exports {
            tree.extend(name.bytes().chain([0]));
            tree.extend([0x80 | (offset & 0x7f) as u8, (offset >> 7) as u8]);
            offset += 4;
        }
        tree.extend(exports.iter().flat_map(|_| [2, 0, 1, 0]));

        let table = [symbols, needs.len(), strings, names.len()];
        let table = command(2, table.map(|n| (n as u32).to_le_bytes()).as_flattened());
        let trie = [strings + names.len(), tree.len()];
        let trie = command(
            0x8000_0033,
            trie.map(|n| (n as u32).to_le_bytes()).as_flattened(),
        );
        let commands = u32::from_le_bytes(file[16..20].try_into().unwrap()) + 2;
        let size = u32::from_le_bytes(file[20..24].try_into().unwrap()) + 40;
        file[16..20].copy_from_slice(&commands.to_le_bytes());
        file[20..24].copy_from_slice(&size.to_le_bytes());
        file.extend([table, trie, entries, names, tree].concat());
        file
    }

    /// What compilers make for the linker.
    pub fn object(cpu: u32, commands: &[Vec<u8>]) -> Vec<u8> {
        of_kind(1, cpu, commands)
    }

    fn of_kind(kind: u8, cpu: u32, commands: &[Vec<u8>]) -> Vec<u8> {
        let mut file = build(cpu, commands);
        file[12] = kind;
        file
    }

    pub fn universal(slices: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut file = [0xcafe_babe, slices.len() as u32]
            .map(u32::to_be_bytes)
            .concat();
        let mut offset = 0x1000;
        for (cpu, slice) in slices {
            let words = [*cpu, 0, offset, slice.len() as u32, 12];
            file.extend(words.map(u32::to_be_bytes).as_flattened());
            offset += 0x1000;
        }
        for (index, (_, slice)) in slices.iter().enumerate() {
            file.resize(0x1000 * (index + 1), 0);
            file.extend(slice);
        }
        file
    }
}

pub mod elf {
    pub const ARM64: u16 = 183;
    pub const X86_64: u16 = 62;

    /// A 64-bit file for Linux. By default, a library without dependencies.
    pub struct File<'a> {
        pub machine: u16,
        /// Only programs have it.
        pub interpreter: &'a str,
        pub soname: &'a str,
        pub needed: &'a [&'a str],
        pub runpath: &'a str,
        /// Libraries, each with a version that it must have.
        pub wanted: &'a [(&'a str, &'a str)],
        pub offers: &'a [&'a str],
        /// Functions, each with the number of the version in `wanted`.
        pub functions: &'a [(&'a str, usize)],
        pub executable_stack: bool,
        pub page: u64,
        /// Adds a part that is empty in the file, this far from the right place.
        pub empty_part: Option<u64>,
        /// What the processor must have. 0 leaves the note out.
        pub instructions: u32,
        /// Which system it is for. Linux has 0 or 3.
        pub abi: u8,
    }

    impl Default for File<'_> {
        fn default() -> Self {
            Self {
                machine: X86_64,
                interpreter: "",
                soname: "",
                needed: &[],
                runpath: "",
                wanted: &[],
                offers: &[],
                functions: &[],
                executable_stack: false,
                page: 0x10000,
                empty_part: None,
                instructions: 0,
                abi: 0,
            }
        }
    }

    /// The text of all names, with the empty one at the beginning.
    struct Names(Vec<u8>);

    impl Names {
        fn add(&mut self, name: &str) -> u32 {
            let place = self.0.len() as u32;
            self.0.extend(name.bytes().chain([0]));
            if name.is_empty() { 0 } else { place }
        }
    }

    impl File<'_> {
        pub fn build(&self) -> Vec<u8> {
            let mut names = Names(vec![0]);
            let mut dynamic: Vec<(u64, u64)> = Vec::new();
            for library in self.needed {
                dynamic.push((1, names.add(library).into()));
            }
            for (tag, text) in [(14, self.soname), (29, self.runpath)] {
                if !text.is_empty() {
                    dynamic.push((tag, names.add(text).into()));
                }
            }
            // One record for each version, even if a library occurs twice.
            let mut needs = Vec::new();
            for (index, (library, version)) in self.wanted.iter().enumerate() {
                let next = if index + 1 < self.wanted.len() { 32 } else { 0 };
                needs.extend([1_u16, 1].map(u16::to_le_bytes).as_flattened());
                let words = [names.add(library), 16, next];
                needs.extend(words.map(u32::to_le_bytes).as_flattened());
                needs.extend(0_u32.to_le_bytes());
                needs.extend([0, index as u16 + 2].map(u16::to_le_bytes).as_flattened());
                let words = [names.add(version), 0];
                needs.extend(words.map(u32::to_le_bytes).as_flattened());
            }
            let mut offers = Vec::new();
            for (index, version) in self.offers.iter().enumerate() {
                let next = if index + 1 < self.offers.len() { 28 } else { 0 };
                let words = [1, 0, index as u16 + 1, 1];
                offers.extend(words.map(u16::to_le_bytes).as_flattened());
                let words = [0, 20, next, names.add(version), 0];
                offers.extend(words.map(u32::to_le_bytes).as_flattened());
            }
            let mut symbols = vec![0; 24];
            let mut numbers = vec![0; 2];
            for (function, version) in self.functions {
                symbols.extend(names.add(function).to_le_bytes());
                symbols.extend([0x12; 1]);
                symbols.extend([0; 19]);
                numbers.extend((*version as u16 + 2).to_le_bytes());
            }

            // The header, up to six entries for parts, and then the tables.
            let mut file = vec![0; 64 + 6 * 56];
            let mut place = |table: &[u8]| {
                file.resize(file.len().next_multiple_of(8), 0);
                let start = file.len() as u64;
                file.extend(table);
                (start, table.len() as u64)
            };
            let interpreter = [self.interpreter.as_bytes(), &[0]].concat();
            let interpreter = place(&interpreter);
            let names = place(&names.0);
            let symbols = place(&symbols);
            let numbers = place(&numbers);
            let needs = place(&needs);
            let offers = place(&offers);
            dynamic.extend([(5, names.0), (10, names.1), (6, symbols.0)]);
            if !self.wanted.is_empty() {
                let count = self.wanted.len() as u64;
                dynamic.extend([(0x6fff_fffe, needs.0), (0x6fff_ffff, count)]);
            }
            if !self.offers.is_empty() {
                let count = self.offers.len() as u64;
                dynamic.extend([(0x6fff_fffc, offers.0), (0x6fff_fffd, count)]);
            }
            // The note `GNU` of type 5, with one property.
            let note = [4, 16, 5, 0x55_4e47, 0xc000_8002, 4, self.instructions, 0];
            let note = place(note.map(u32::to_le_bytes).as_flattened());
            dynamic.push((0, 0));
            let entries = dynamic.iter().flat_map(|(tag, value)| [*tag, *value]);
            let dynamic = place(&entries.flat_map(u64::to_le_bytes).collect::<Vec<_>>());

            // Type, table of names or symbols, size of an entry.
            let kinds: [(u32, u32, u64, (u64, u64)); 5] = [
                (0, 0, 0, (0, 0)),
                (3, 0, 0, names),
                (11, 1, 24, symbols),
                (0x6fff_ffff, 2, 2, numbers),
                (0x6fff_fffe, 1, 0, needs),
            ];
            let mut sections = Vec::new();
            for (kind, link, entry, (start, size)) in kinds {
                sections.extend([0, kind].map(u32::to_le_bytes).as_flattened());
                sections.extend([0, start, start, size].map(u64::to_le_bytes).as_flattened());
                let count = self.wanted.len() as u32;
                sections.extend([link, count].map(u32::to_le_bytes).as_flattened());
                sections.extend([8, entry].map(u64::to_le_bytes).as_flattened());
            }
            let sections = place(&sections);

            let size = file.len() as u64;
            let mut parts = vec![
                (1, 5, (0, size), self.page),
                (2, 6, dynamic, 8),
                (
                    0x6474_e551,
                    6 + u32::from(self.executable_stack),
                    (0, 0),
                    16,
                ),
            ];
            if !self.interpreter.is_empty() {
                parts.push((3, 4, interpreter, 1));
            }
            if self.instructions != 0 {
                parts.push((0x6474_e553, 4, note, 8));
            }
            let places = parts.len();
            if self.empty_part.is_some() {
                parts.push((1, 6, (0, 0), 0x1000));
            }
            for (index, (kind, flags, (start, size), align)) in parts.iter().enumerate() {
                let words = [*kind, *flags].map(u32::to_le_bytes);
                let moved = self.empty_part.filter(|_| index == places).unwrap_or(0);
                let address = start + moved;
                let numbers =
                    [*start, address, address, *size, *size, *align].map(u64::to_le_bytes);
                let entry = [words.as_flattened(), numbers.as_flattened()].concat();
                file[64 + 56 * index..][..56].copy_from_slice(&entry);
            }
            file[..8].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1, self.abi]);
            let words = [3, self.machine].map(u16::to_le_bytes);
            file[16..20].copy_from_slice(words.as_flattened());
            file[20] = 1;
            file[32] = 64;
            file[40..48].copy_from_slice(&sections.0.to_le_bytes());
            let words = [64, 56, parts.len() as u16, 64, 5, 1].map(u16::to_le_bytes);
            file[52..64].copy_from_slice(words.as_flattened());
            file
        }
    }
}
