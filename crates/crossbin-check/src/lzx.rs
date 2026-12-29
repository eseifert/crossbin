// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Unpacks LZX, a compression that cabinets can have. The format is described in
//! [MS-PATCH]. The cabinets only lack the longer matches, which came later.
//!
//! This is where installers take most of the time. So the buffer has the bits for most
//! matches at once, and most symbols need one look into a small table.
//!
//! [MS-PATCH]: https://learn.microsoft.com/en-us/openspecs/exchange_server_protocols/ms-patch/

use std::array;

/// The most that one call unpacks to.
const CHUNK: usize = 1 << 15;
/// Matches are copied in steps of this size, which may go beyond their end.
const STEP: usize = 16;

/// Symbols below this number are bytes, and the others are matches.
const BYTES: usize = 256;
const MOST_SYMBOLS: usize = BYTES + 8 * 50;
const LENGTHS: usize = 249;

/// Each distance has a slot, which stands for a range of them. So many bits tell the
/// place in the range.
const fn extra_bits(slot: usize) -> u32 {
    match slot {
        0..4 => 0,
        4..36 => slot as u32 / 2 - 1,
        _ => 17,
    }
}

/// The first distance of each slot.
const FIRST: [u32; 50] = {
    let mut first = [0; 50];
    let mut slot = 1;
    while slot < 50 {
        first[slot] = first[slot - 1] + (1 << extra_bits(slot - 1));
        slot += 1;
    }
    first
};

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Verbatim,
    /// The lowest three bits of the distances have a code of their own.
    Aligned,
    Stored,
}

pub(crate) struct Lzx {
    /// What was unpacked. If it is full, the last part moves to the beginning.
    data: Vec<u8>,
    end: usize,
    /// Matches go back no further than this.
    window: usize,
    /// How many chunks there were, or `None` before the first one.
    chunks: Option<usize>,
    /// The size of the program, if its calls were changed to absolute addresses.
    calls: Option<i32>,
    kind: Kind,
    /// So many bytes follow in this block.
    left: usize,
    /// Blocks without compression end with an additional byte if their size is odd.
    odd: bool,
    /// The last three distances.
    recent: [usize; 3],
    symbols: usize,
    /// Each block only has the differences from the one before.
    symbol_bits: [u8; MOST_SYMBOLS],
    length_bits: [u8; LENGTHS],
    main: Tree,
    lengths: Tree,
    aligned: Tree,
}

impl Lzx {
    /// `window` is the number of bits of its size. Returns `None` if there is no such
    /// window.
    pub fn new(window: u16) -> Option<Self> {
        let slots = match window {
            15..=19 => 2 * usize::from(window),
            20 => 42,
            21 => 50,
            _ => return None,
        };
        let window = 1 << window;
        Some(Self {
            data: vec![0; 2 * window + CHUNK + STEP],
            end: 0,
            window,
            chunks: None,
            calls: None,
            kind: Kind::Stored,
            left: 0,
            odd: false,
            recent: [1; 3],
            symbols: BYTES + 8 * slots,
            symbol_bits: [0; MOST_SYMBOLS],
            length_bits: [0; LENGTHS],
            main: Tree::default(),
            lengths: Tree::default(),
            aligned: Tree::default(),
        })
    }

    /// Unpacks `input` to exactly `size` bytes. Returns `None` if it is damaged. After
    /// that, the content of the next one is random.
    pub fn unpack(&mut self, input: &[u8], size: usize, output: &mut Vec<u8>) -> Option<()> {
        if size > CHUNK {
            return None;
        }
        if self.end + size + STEP > self.data.len() {
            self.data.copy_within(self.end - self.window..self.end, 0);
            self.end = self.window;
        }
        let mut bits = Bits::new(input);
        if self.chunks.is_none() && bits.take(1) == 1 {
            self.calls = Some((bits.take(16) << 16 | bits.take(16)) as i32);
        }
        let start = self.end;
        let end = start + size;
        while self.end < end {
            if self.left == 0 {
                self.next_block(&mut bits)?;
            }
            let stop = end.min(self.end + self.left);
            let before = self.end;
            match self.kind {
                Kind::Stored => {
                    let data = bits.bytes(stop - before)?;
                    self.data[before..stop].copy_from_slice(data);
                    self.end = stop;
                }
                Kind::Verbatim => self.matches::<false>(&mut bits, stop)?,
                Kind::Aligned => self.matches::<true>(&mut bits, stop)?,
            }
            self.left -= self.end - before;
            if self.left == 0 && self.odd {
                self.odd = bits.bytes(1).is_none();
            }
        }
        output.clear();
        output.extend(&self.data[start..end]);
        let chunk = self.chunks.map_or(0, |chunks| chunks + 1);
        self.chunks = Some(chunk);
        if let Some(size) = self.calls.filter(|_| chunk < 1 << 15) {
            restore_calls(output, (chunk * CHUNK) as i32, size);
        }
        bits.enough().then_some(())
    }

    fn next_block(&mut self, bits: &mut Bits<'_>) -> Option<()> {
        if self.odd {
            bits.bytes(1)?;
            self.odd = false;
        }
        let kind = bits.take(3);
        self.left = (bits.take(16) << 8 | bits.take(8)) as usize;
        self.kind = match kind {
            1 => Kind::Verbatim,
            2 => Kind::Aligned,
            3 => Kind::Stored,
            _ => return None,
        };
        if self.kind == Kind::Stored {
            bits.align();
            let recent = bits.bytes(12)?.as_chunks().0;
            self.recent = array::from_fn(|n| u32::from_le_bytes(recent[n]) as usize);
            self.odd = self.left % 2 == 1;
        } else {
            if self.kind == Kind::Aligned {
                let lengths: [u8; 8] = array::from_fn(|_| bits.take(3) as u8);
                self.aligned.set(&lengths)?;
            }
            let (bytes, matches) = self.symbol_bits[..self.symbols].split_at_mut(BYTES);
            read_lengths(bits, bytes)?;
            read_lengths(bits, matches)?;
            read_lengths(bits, &mut self.length_bits)?;
            self.main.set(&self.symbol_bits)?;
            self.lengths.set(&self.length_bits)?;
        }
        (self.left > 0).then_some(())
    }

    /// Unpacks until `stop`, which the last match must not exceed.
    fn matches<const ALIGNED: bool>(&mut self, bits: &mut Bits<'_>, stop: usize) -> Option<()> {
        let data = self.data.as_mut_slice();
        let mut at = self.end;
        let mut recent = self.recent;
        while at < stop {
            // A match without a long length needs up to 16 bits for the symbol, and 21 for
            // the distance.
            bits.fill();
            let symbol = self.main.next(bits)?;
            if symbol < BYTES {
                data[at] = symbol as u8;
                at += 1;
                continue;
            }
            let symbol = symbol - BYTES;
            let mut length = symbol % 8 + 2;
            if length == 9 {
                length += self.lengths.next(bits)?;
                bits.fill();
            }
            let slot = symbol / 8;
            let distance = match slot {
                0 => recent[0],
                1 | 2 => {
                    recent.swap(0, slot);
                    recent[0]
                }
                _ => {
                    let extra = extra_bits(slot);
                    let place = if ALIGNED && extra >= 3 {
                        let high = bits.have(extra - 3) << 3;
                        high + self.aligned.next(bits)? as u32
                    } else {
                        bits.have(extra)
                    };
                    let distance = (FIRST[slot] + place) as usize - 2;
                    recent = [distance, recent[0], recent[1]];
                    distance
                }
            };
            // Also finds a distance of zero.
            if distance.wrapping_sub(1) >= at || length > stop - at {
                return None;
            }
            let from = at - distance;
            if distance >= STEP {
                for step in (0..length).step_by(STEP) {
                    let part: [u8; STEP] = *data[from + step..].first_chunk()?;
                    *data[at + step..].first_chunk_mut()? = part;
                }
            } else {
                for n in 0..length {
                    data[at + n] = data[from + n];
                }
            }
            at += length;
        }
        self.end = at;
        self.recent = recent;
        Some(())
    }
}

/// Programs get smaller if all calls of a function have the same address, instead of the
/// distance from the call. This turns them back.
fn restore_calls(data: &mut [u8], start: i32, size: i32) {
    let last = data.len().saturating_sub(10);
    let mut at = 0;
    while let Some(next) = memchr::memchr(0xe8, data.get(at..last).unwrap_or_default()) {
        at += next;
        let place = start + at as i32;
        if let Some(number) = data[at + 1..].first_chunk_mut() {
            let address = i32::from_le_bytes(*number);
            if (-place..size).contains(&address) {
                let distance = match address {
                    0.. => address - place,
                    _ => address + size,
                };
                *number = distance.to_le_bytes();
            }
        }
        at += 5;
    }
}

/// Reads how many bits each symbol of a tree has.
fn read_lengths(bits: &mut Bits<'_>, lengths: &mut [u8]) -> Option<()> {
    let own: [u8; 20] = array::from_fn(|_| bits.take(4) as u8);
    let mut tree = Tree::default();
    tree.set(&own)?;
    let mut at = 0;
    while at < lengths.len() {
        bits.fill();
        let symbol = tree.next(bits)?;
        // The new length is lower than the last one by so much, and 16 follows after 0.
        let less = |last: u8, symbol: usize| (last + 17 - symbol as u8) % 17;
        let (count, length) = match symbol {
            0..=16 => (1, less(lengths[at], symbol)),
            17 => (4 + bits.have(4), 0),
            18 => (20 + bits.have(5), 0),
            _ => {
                let count = 4 + bits.have(1);
                let symbol = tree.next(bits).filter(|symbol| *symbol <= 16)?;
                (count, less(lengths[at], symbol))
            }
        };
        let end = at + count as usize;
        lengths.get_mut(at..end)?.fill(length);
        at = end;
    }
    Some(())
}

/// So many bits are looked up at once. Longer symbols are rare.
const QUICK: u32 = 11;

/// A Huffman code, in which symbols with the same number of bits follow each other.
struct Tree {
    /// The symbol and its number of bits for what comes next, or 0 if it is longer.
    quick: [u16; 1 << QUICK],
    /// All symbols, those with the fewest bits first.
    sorted: [u16; MOST_SYMBOLS],
    /// For each number of bits, the end of these codes, filled up to 16 bits, and the
    /// end of the symbols.
    ends: [(u32, usize); 17],
}

impl Default for Tree {
    fn default() -> Self {
        Self {
            quick: [0; 1 << QUICK],
            sorted: [0; MOST_SYMBOLS],
            ends: [(0, 0); 17],
        }
    }
}

impl Tree {
    /// `lengths` has the number of bits of each symbol, or 0 if it does not occur. Returns
    /// `None` if some codes would have no meaning, or two.
    fn set(&mut self, lengths: &[u8]) -> Option<()> {
        let mut counts = [0; 17];
        for length in lengths {
            counts[usize::from(*length)] += 1;
        }
        let (mut code, mut count) = (0, 0);
        let mut next = [0; 17];
        self.ends = [(0, 0); 17];
        for length in 1..17 {
            next[length] = count;
            code += (counts[length] as u32) << (16 - length);
            count += counts[length];
            self.ends[length] = (code, count);
        }
        // A tree without symbols is fine as long as nobody uses it.
        if code != 1 << 16 && count > 0 {
            return None;
        }
        for (symbol, length) in (0..).zip(lengths) {
            if *length > 0 {
                let place = &mut next[usize::from(*length)];
                self.sorted[*place] = symbol;
                *place += 1;
            }
        }
        self.quick.fill(0);
        let mut quick = self.quick.iter_mut();
        let mut sorted = self.sorted.iter();
        for length in 1..=QUICK {
            for symbol in sorted.by_ref().take(counts[length as usize]) {
                let same = quick.by_ref().take(1 << (QUICK - length));
                same.for_each(|entry| *entry = symbol << 4 | length as u16);
            }
        }
        Some(())
    }

    /// The buffer has to be filled.
    #[inline(always)]
    fn next(&self, bits: &mut Bits<'_>) -> Option<usize> {
        let entry = self.quick[(bits.buffer >> (64 - QUICK)) as usize];
        if entry > 0 {
            bits.drop(u32::from(entry & 15));
            return Some(usize::from(entry >> 4));
        }
        let code = (bits.buffer >> 48) as u32;
        let length = (QUICK as usize + 1..17).find(|length| code < self.ends[*length].0)?;
        let (end, last) = self.ends[length];
        bits.drop(length as u32);
        let before_last = (end - 1 - code) >> (16 - length);
        let symbol = self.sorted.get(last - 1 - before_last as usize)?;
        Some(usize::from(*symbol))
    }
}

/// The bits are in units of two bytes, the highest one of each first.
struct Bits<'a> {
    data: &'a [u8],
    /// What of the data is in the buffer. This goes on behind the end, as if there were
    /// zeros, so that only one place has to look whether there was enough.
    at: usize,
    /// The next bit is the highest one.
    buffer: u64,
    count: u32,
}

impl<'a> Bits<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            at: 0,
            buffer: 0,
            count: 0,
        }
    }

    /// After that, there are at least 48 bits.
    #[inline(always)]
    fn fill(&mut self) {
        let next = self.data.get(self.at..).unwrap_or_default();
        let next = match next.first_chunk() {
            Some(next) => *next,
            None => {
                let mut last = [0; 8];
                last[..next.len()].copy_from_slice(next);
                last
            }
        };
        let units = u64::from_be_bytes(next);
        const LOW: u64 = 0x00ff_00ff_00ff_00ff;
        let units = (units & LOW) << 8 | (units >> 8) & LOW;
        // A part of a unit may get in twice, which changes nothing.
        self.buffer |= units >> self.count;
        let count = (63 - self.count) / 16;
        self.at += 2 * count as usize;
        self.count += 16 * count;
    }

    #[inline(always)]
    fn drop(&mut self, count: u32) {
        self.buffer <<= count;
        self.count -= count;
    }

    /// For up to 17 bits that are in the buffer.
    #[inline(always)]
    fn have(&mut self, count: u32) -> u32 {
        let bits = self.buffer >> 1 >> (63 - count);
        self.drop(count);
        bits as u32
    }

    fn take(&mut self, count: u32) -> u32 {
        self.fill();
        self.have(count)
    }

    /// Goes to the next unit, also from the beginning of one. After bytes, units can
    /// begin at odd places.
    fn align(&mut self) {
        self.at -= self.count as usize / 16 * 2;
        if self.count.is_multiple_of(16) {
            self.at += 2;
        }
        self.buffer = 0;
        self.count = 0;
    }

    /// Bytes between the bits, for which the buffer has to be empty.
    fn bytes(&mut self, count: usize) -> Option<&'a [u8]> {
        let bytes = self.data.get(self.at..)?.get(..count)?;
        self.at += count;
        Some(bytes)
    }

    fn enough(&self) -> bool {
        self.at * 8 - self.count as usize <= self.data.len() * 8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISTANCES: [usize; 7] = [1, 2, 16, 40, 900, 3000, 30_000];

    /// Writes LZX with a code that is good enough for tests.
    struct Writer {
        window: u16,
        /// The fewest bits of a symbol. The lower this is, the longer are the others.
        shortest: u8,
        chunks: Vec<Vec<u8>>,
        bits: (u32, u32),
        written: usize,
        recent: [usize; 3],
        /// Where to look for matches.
        distances: Vec<usize>,
        symbol_bits: Vec<u8>,
        length_bits: Vec<u8>,
        aligned_bits: Vec<u8>,
    }

    /// As many bits for each symbol that all codes have a meaning.
    fn code(count: usize, shortest: u8, longest: u8) -> Vec<u8> {
        let mut lengths = vec![longest; count];
        let mut left = (1 << longest) - count;
        for length in &mut lengths {
            while *length > shortest && left >= 1 << (longest - *length) {
                left -= 1 << (longest - *length);
                *length -= 1;
            }
        }
        assert_eq!(left, 0);
        lengths
    }

    impl Writer {
        fn new(window: u16, shortest: u8) -> Self {
            let slots = Lzx::new(window).unwrap().symbols;
            let mut writer = Self {
                window,
                shortest,
                chunks: vec![Vec::new()],
                bits: (0, 0),
                written: 0,
                recent: [1; 3],
                distances: DISTANCES.to_vec(),
                symbol_bits: vec![0; slots],
                length_bits: vec![0; LENGTHS],
                aligned_bits: code(8, 2, 7),
            };
            // No calls to restore.
            writer.bits(0, 1);
            writer
        }

        fn chunk(&mut self) -> &mut Vec<u8> {
            self.chunks.last_mut().unwrap()
        }

        fn bits(&mut self, value: u32, count: u32) {
            for bit in (0..count).rev() {
                self.bits = (self.bits.0 << 1 | (value >> bit & 1), self.bits.1 + 1);
                if self.bits.1 == 16 {
                    let unit = self.bits.0 as u16;
                    self.chunk().extend(unit.to_le_bytes());
                    self.bits = (0, 0);
                }
            }
        }

        fn symbol(&mut self, lengths: &[u8], symbol: usize) {
            let before = |other: usize| {
                let (own, other) = ((lengths[symbol], symbol), (lengths[other], other));
                other.0 > 0 && other < own
            };
            let length = lengths[symbol];
            let all = (0..lengths.len()).filter(|other| before(*other));
            let code: u32 = all.map(|other| 1 << (16 - lengths[other])).sum();
            self.bits(code >> (16 - length), length.into());
        }

        /// The next part of the output was written.
        fn advance(&mut self, count: usize) {
            self.written += count;
            if self.written.is_multiple_of(CHUNK) {
                if self.bits.1 > 0 {
                    self.bits(0, 16 - self.bits.1);
                }
                self.chunks.push(Vec::new());
            }
        }

        fn lengths(&mut self, before: &[u8], lengths: &[u8]) {
            // All symbols of this code have 4 or 5 bits.
            let own = code(20, 4, 5);
            own.iter().for_each(|length| self.bits((*length).into(), 4));
            let mut at = 0;
            while at < lengths.len() {
                let same = lengths[at..]
                    .iter()
                    .take_while(|length| **length == lengths[at]);
                let same = same.count();
                let change = (usize::from(before[at]) + 17 - usize::from(lengths[at])) % 17;
                at += match same {
                    20.. if lengths[at] == 0 => {
                        self.symbol(&own, 18);
                        self.bits(same.min(51) as u32 - 20, 5);
                        same.min(51)
                    }
                    4.. if lengths[at] == 0 => {
                        self.symbol(&own, 17);
                        self.bits(same.min(19) as u32 - 4, 4);
                        same.min(19)
                    }
                    4.. => {
                        self.symbol(&own, 19);
                        self.bits(same.min(5) as u32 - 4, 1);
                        self.symbol(&own, change);
                        same.min(5)
                    }
                    _ => {
                        self.symbol(&own, change);
                        1
                    }
                };
            }
        }

        fn block(&mut self, kind: Kind, all: &[u8], size: usize) {
            let number = [Kind::Verbatim, Kind::Aligned, Kind::Stored];
            let number = number.iter().position(|other| *other == kind).unwrap();
            self.bits(number as u32 + 1, 3);
            self.bits(size as u32, 24);
            let end = self.written + size;
            if kind == Kind::Stored {
                self.bits(0, 16 - self.bits.1);
                self.recent = [5, 70, 900];
                for distance in self.recent {
                    self.chunk().extend((distance as u32).to_le_bytes());
                }
                while self.written < end {
                    let next = (self.written / CHUNK + 1) * CHUNK;
                    let part = &all[self.written..end.min(next)];
                    self.chunk().extend(part);
                    if self.written + part.len() == end && size % 2 == 1 {
                        self.chunk().push(0);
                    }
                    self.advance(part.len());
                }
                return;
            }
            if kind == Kind::Aligned {
                let lengths = self.aligned_bits.clone();
                lengths
                    .iter()
                    .for_each(|length| self.bits((*length).into(), 3));
            }
            let mut symbols = code(self.symbol_bits.len(), self.shortest, 16);
            // Matches get the short codes in some blocks, and the long ones in others.
            if self.written % 2 == 1 {
                symbols.reverse();
            }
            let lengths = code(LENGTHS, self.shortest, 16);
            let before = std::mem::replace(&mut self.symbol_bits, symbols.clone());
            self.lengths(&before[..BYTES], &symbols[..BYTES]);
            self.lengths(&before[BYTES..], &symbols[BYTES..]);
            let before = std::mem::replace(&mut self.length_bits, lengths.clone());
            self.lengths(&before, &lengths);
            while self.written < end {
                let at = self.written;
                let most = (end - at).min(CHUNK - at % CHUNK).min(257);
                let reach = at.min((1 << self.window) - 3);
                let distances = self.recent.into_iter().chain(self.distances.clone());
                let same = |distance: usize| {
                    let pairs = all[at..at + most].iter().zip(&all[at - distance..]);
                    (pairs.take_while(|(a, b)| a == b).count(), distance)
                };
                let distances = distances.filter(|distance| (1..=reach).contains(distance));
                let (length, distance) = distances.map(same).max().unwrap_or_default();
                if length < 2 {
                    self.symbol(&symbols, all[at].into());
                    self.advance(1);
                    continue;
                }
                let known = self.recent.iter().position(|other| *other == distance);
                let place = distance as u32 + 2;
                let slot = known
                    .unwrap_or_else(|| FIRST.iter().rposition(|first| *first <= place).unwrap());
                match known {
                    Some(known) => self.recent.swap(0, known),
                    None => self.recent = [distance, self.recent[0], self.recent[1]],
                }
                self.symbol(&symbols, BYTES + 8 * slot + (length - 2).min(7));
                if length >= 9 {
                    self.symbol(&lengths, length - 9);
                }
                if known.is_none() {
                    let extra = extra_bits(slot);
                    let place = place - FIRST[slot];
                    if kind == Kind::Aligned && extra >= 3 {
                        self.bits(place >> 3, extra - 3);
                        let aligned = self.aligned_bits.clone();
                        self.symbol(&aligned, place as usize % 8);
                    } else {
                        self.bits(place, extra);
                    }
                }
                self.advance(length);
            }
        }

        fn finish(mut self) -> Vec<Vec<u8>> {
            if self.bits.1 > 0 {
                self.bits(0, 16 - self.bits.1);
            }
            self.chunks
        }
    }

    /// Something with parts that repeat.
    fn sample(size: usize) -> Vec<u8> {
        let mut data: Vec<u8> = Vec::new();
        let mut random = 1_u32;
        while data.len() < size {
            random = random.wrapping_mul(0x915f_77f5).wrapping_add(1);
            let [a, b, c, _] = random.to_be_bytes();
            let distance = DISTANCES[usize::from(a) % DISTANCES.len()];
            if distance > data.len() || b % 4 == 0 {
                data.extend([a, b, c]);
            } else {
                let length = if b % 4 == 1 { 257 } else { usize::from(c % 30) };
                (0..length).for_each(|_| data.push(data[data.len() - distance]));
            }
        }
        data.truncate(size);
        data
    }

    fn unpack(window: u16, chunks: &[Vec<u8>], size: usize) -> Option<Vec<u8>> {
        let mut state = Lzx::new(window).unwrap();
        let (mut all, mut output) = (Vec::new(), Vec::new());
        for chunk in chunks.iter().filter(|chunk| !chunk.is_empty()) {
            state.unpack(chunk, CHUNK.min(size - all.len()), &mut output)?;
            all.extend(&output);
        }
        Some(all)
    }

    /// Several blocks of all kinds. Some begin at odd places in a chunk, and one is
    /// longer than a chunk.
    fn pack(window: u16, shortest: u8, data: &[u8]) -> Vec<Vec<u8>> {
        let mut writer = Writer::new(window, shortest);
        let kinds = [Kind::Verbatim, Kind::Stored, Kind::Aligned, Kind::Stored];
        let sizes = [9001, 40_001, 20_000, 301, 7, 24_691];
        let mut blocks = kinds.iter().cycle().zip(sizes.iter().cycle());
        while writer.written < data.len() {
            let (kind, size) = blocks.next().unwrap();
            writer.block(*kind, data, (data.len() - writer.written).min(*size));
        }
        writer.finish()
    }

    #[test]
    fn unpacks_all_kinds_of_blocks() {
        assert_eq!((FIRST[4], FIRST[36], FIRST[49]), (4, 1 << 18, 15 << 17));
        for (window, shortest) in [(15, 1), (15, 7), (17, 1), (21, 7)] {
            // Enough for the oldest part to be dropped from the smaller windows.
            let data = sample(if window == 21 { 300_000 } else { 500_001 });
            let packed = pack(window, shortest, &data);
            assert!(unpack(window, &packed, data.len()).unwrap() == data);
        }
        assert!(Lzx::new(14).is_none() && Lzx::new(22).is_none());
    }

    #[test]
    fn has_enough_bits_for_the_longest_matches() {
        let mut data = sample(280_000);
        let mut writer = Writer::new(21, 1);
        writer.distances = (0..20).map(|n| 262_144 + 701 * n).collect();
        for distance in writer.distances.iter().cycle().take(200) {
            (0..257).for_each(|_| data.push(data[data.len() - distance]));
        }
        writer.block(Kind::Stored, &data, 280_000);
        writer.block(Kind::Aligned, &data, data.len() - 280_000);
        assert!(unpack(21, &writer.finish(), data.len()).unwrap() == data);
    }

    #[test]
    fn survives_damaged_data() {
        let data = sample(70_000);
        for shortest in [1, 7] {
            let good = pack(15, shortest, &data);
            for at in (0..good[0].len()).step_by(37) {
                let mut bad = good.clone();
                bad[0][at] ^= [0xff, 1, 0x80, 0x10][at % 4];
                unpack(15, &bad, data.len());
                bad[0].truncate(at);
                assert!(unpack(15, &bad, data.len()).is_none());
            }
        }
    }

    #[test]
    fn restores_calls() {
        let call = |address: i32| [&[0xe8][..], &address.to_le_bytes()].concat();
        let calls = |addresses: [i32; 5]| {
            let calls = addresses.map(call).concat();
            [&[0; 100][..], &calls, &[0; 6]].concat()
        };
        // The first call is at 1100. Those out of the program stay as they are, and so do
        // the last ten bytes.
        let mut data = calls([5000, 0, -1110, -1200, 7000]);
        restore_calls(&mut data, 1000, 6000);
        assert_eq!(data, calls([3900, -1105, 4890, -1200, 7000]));
        let mut data = calls([9000, 9000, 9000, 9000, 9000]);
        restore_calls(&mut data, 1000, 10_000);
        assert_eq!(data, calls([7900, 7895, 7890, 7885, 7880]));
    }
}
