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
        let words = [1, major << 16, sdk << 16, 0].map(u32::to_le_bytes);
        command(0x32, words.as_flattened())
    }

    /// A command that refers to an empty signature.
    pub fn signature() -> Vec<u8> {
        command(0x1d, &[0; 8])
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
