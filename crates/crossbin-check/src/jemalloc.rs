// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Finds out for which memory pages jemalloc was built. Many programs contain this
//! allocator, and it ends them if the system has larger pages. The size is nowhere in
//! the file but in the instruction that compares it. This looks for the message, for
//! the code that prints it, and for the comparison that leads there.

use memchr::memmem;

const MESSAGE: &[u8] = b"<jemalloc>: Unsupported system page size";

/// The code that prints the message is close to the comparison, in the same function.
const REACH: usize = 1500;

/// Each program has one. A hostile file could have millions.
const MOST_PLACES: usize = 16;

/// A part of the file that is loaded into memory.
pub(crate) struct Part<'a> {
    pub address: u64,
    pub data: &'a [u8],
    pub is_code: bool,
}

/// The largest memory pages that it works with, if an arm64 file contains jemalloc.
pub(crate) fn largest_page(parts: &[Part<'_>]) -> Option<u64> {
    let message = parts.iter().find_map(|part| {
        let at = memmem::find(part.data, MESSAGE)?;
        part.address.checked_add(at as u64)
    })?;
    let code = parts.iter().filter(|part| part.is_code);
    code.filter_map(|part| compared(part, message)).min()
}

/// The size that is compared before the code goes to the message.
fn compared(part: &Part<'_>, message: u64) -> Option<u64> {
    let words = part.data.as_chunks().0;
    let word = |at: usize| words.get(at).map(|bytes| u32::from_le_bytes(*bytes));
    let prints = |at: &usize| {
        let address = part.address.wrapping_add(4 * *at as u64);
        let Some((register, page)) = word(*at).and_then(|word| adrp(word, address)) else {
            return false;
        };
        page == message & !0xfff
            && (at + 1..at + 9).any(|next| {
                // add, with the rest of the address
                word(next).is_some_and(|word| {
                    word & 0xffc0_0000 == 0x9100_0000
                        && word >> 5 & 31 == register
                        && u64::from(word >> 10 & 0xfff) == message & 0xfff
                })
            })
    };
    let places = (0..words.len()).filter(prints).take(MOST_PLACES);
    let sizes = places.flat_map(|place| {
        (place.saturating_sub(REACH)..place + REACH).filter_map(move |at| {
            let (condition, target) = branch(word(at)?, at)?;
            let leads_there = match condition {
                // Larger: goes to the message.
                8 => (place.saturating_sub(6)..=place).contains(&target),
                // Not larger: goes around it.
                9 => (at + 1..at + 7).contains(&place),
                _ => false,
            };
            let before = (at.saturating_sub(5)..at).rev();
            leads_there.then(|| before.filter_map(word).find_map(compares))?
        })
    });
    sizes.filter(|size| size.is_power_of_two()).min()
}

/// The register, and the page that it points to afterwards.
fn adrp(word: u32, address: u64) -> Option<(u32, u64)> {
    if word & 0x9f00_0000 != 0x9000_0000 {
        return None;
    }
    let pages = signed((word >> 5 & 0x7_ffff) << 2 | word >> 29 & 3, 21);
    let page = (address & !0xfff).wrapping_add_signed(pages << 12);
    Some((word & 31, page))
}

/// The condition of a branch, and the instruction that it goes to.
fn branch(word: u32, at: usize) -> Option<(u32, usize)> {
    if word & 0xff00_0010 != 0x5400_0000 {
        return None;
    }
    let distance = signed(word >> 5 & 0x7_ffff, 19);
    let target = at.checked_add_signed(isize::try_from(distance).ok()?)?;
    Some((word & 15, target))
}

/// The number that a register with 64 bits is compared with, in steps of 4096.
fn compares(word: u32) -> Option<u64> {
    (word & 0xffc0_001f == 0xf140_001f).then(|| u64::from(word >> 10 & 0xfff) << 12)
}

fn signed(value: u32, bits: u32) -> i64 {
    let value = i64::from(value);
    if value >> (bits - 1) == 0 {
        value
    } else {
        value - (1 << bits)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOP: u32 = 0xd503_201f;

    /// Code at 0x10000, which compares, and prints the message at 0x20a10.
    fn code(pages: u32, around: bool) -> Vec<u8> {
        let mut words = vec![NOP; 40];
        words[3] = 0xf140_001f | pages << 10; // cmp x0, #pages, lsl #12
        // b.hi or b.ls
        let place = if around { 5 } else { 30 };
        words[4] = match around {
            false => 0x5400_0008 | (place as u32 - 4) << 5,
            true => 0x5400_0009 | 10 << 5,
        };
        words[place] = 0x9000_0080; // adrp x0, 0x20000
        words[place + 1] = 0x9100_0000 | 0xa10 << 10; // add x0, x0, #0xa10
        words.into_iter().flat_map(u32::to_le_bytes).collect()
    }

    fn page_of(code: &[u8]) -> Option<u64> {
        let text = [&[0; 0x10][..], MESSAGE].concat();
        let part = |address, data, is_code| Part {
            address,
            data,
            is_code,
        };
        largest_page(&[part(0x1_0000, code, true), part(0x2_0a00, &text, false)])
    }

    #[test]
    fn finds_the_size_that_is_compared() {
        for around in [false, true] {
            assert_eq!(page_of(&code(1, around)), Some(0x1000));
            assert_eq!(page_of(&code(16, around)), Some(0x1_0000));
            // No compiler does this.
            assert_eq!(page_of(&code(3, around)), None);
        }
        assert_eq!(page_of(&[]), None);
        assert_eq!(page_of(&code(1, false)[..100]), None);
    }

    #[test]
    fn stops_looking_in_a_file_that_wastes_time() {
        let all: Vec<u8> = [0x9000_0080_u32, 0x9100_0000 | 0xa10 << 10]
            .iter()
            .flat_map(|word| word.to_le_bytes())
            .collect();
        assert_eq!(page_of(&all.repeat(1 << 18)), None);
    }

    #[test]
    fn reads_negative_distances() {
        assert_eq!(adrp(0xf0ff_ffe0, 0x5008), Some((0, 0x4000)));
        assert_eq!(branch(0x54ff_ffe8, 9), Some((8, 8)));
        assert_eq!(branch(0x54ff_ffe8, 0), None);
    }
}
