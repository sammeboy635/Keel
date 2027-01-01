//! Tamp, a compression format for small computers: <https://github.com/BrianPugh/tamp>. This is its first
//! version, without the header and the marks between packets, because `Compress` has its own.
//!
//! The data becomes a row of bits. A byte is written as it is, or a few bytes as where they are in the window:
//! the last 512 bytes that went through. At first, that holds some common characters in a fixed order.

/// The window is this many bits of an index long: 512 bytes.
const WINDOW_BITS: u32 = 9;
const WINDOW: usize = 1 << WINDOW_BITS;
/// The fewest bytes that are shorter as a place in the window.
const SHORTEST: usize = 2;
/// The code for each length from `SHORTEST` on, and how many bits it has.
const LENGTHS: [(u32, u32); 14] = [
    (0b0, 1),
    (0b11, 2),
    (0b1000, 4),
    (0b1011, 4),
    (0b10100, 5),
    (0b100100, 6),
    (0b100110, 6),
    (0b101011, 6),
    (0b1001011, 7),
    (0b1010100, 7),
    (0b10010100, 8),
    (0b10010101, 8),
    (0b10101010, 8),
    (0b100111, 6),
];
const LONGEST_CODE: u32 = 8;
const LONGEST: usize = SHORTEST + LENGTHS.len() - 1;
const COMMON: &[u8; 16] = b" \x000ei>to<ans\nr/.";

/// The last bytes that went through, which both sides know.
pub struct Window {
    bytes: Vec<u8>,
    /// Where the next byte goes, instead of the oldest.
    next: usize,
}

impl Window {
    /// What both sides start with.
    pub fn new() -> Self {
        let mut random: u32 = 0xE000_0498;
        let mut bytes = Vec::with_capacity(WINDOW);
        while bytes.len() < WINDOW {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            bytes.extend((0..8).map(|index| COMMON[(random >> (index * 4)) as usize % COMMON.len()]));
        }
        Self { bytes, next: 0 }
    }

    pub fn compress(&mut self, data: &[u8]) -> Vec<u8> {
        let mut bits = BitWriter { bytes: Vec::new(), free: 0 };
        let mut rest = data;
        while let [first, ..] = rest {
            let length = match self.find(&rest[..rest.len().min(LONGEST)]) {
                Some((start, length)) => {
                    let (code, size) = LENGTHS[length - SHORTEST];
                    bits.write(0, 1);
                    bits.write(code, size);
                    bits.write(start as u32, WINDOW_BITS);
                    length
                }
                None => {
                    bits.write(1, 1);
                    bits.write((*first).into(), u8::BITS);
                    1
                }
            };
            let (done, next) = rest.split_at(length);
            self.add(done);
            rest = next;
        }
        bits.bytes
    }

    /// `None` if it's damaged, or has more than `most` bytes. The window is of no use after that.
    pub fn decompress(&mut self, data: &[u8], most: usize) -> Option<Vec<u8>> {
        let mut bits = BitReader { bytes: data, at: 0 };
        let mut all = Vec::new();
        // Fewer bits than that only fill up the last byte.
        while bits.left() >= u8::BITS as usize {
            let start = all.len();
            if bits.read(1)? == 1 {
                all.push(bits.read(u8::BITS)? as u8);
            } else {
                let length = bits.read_length()?;
                let from = bits.read(WINDOW_BITS)? as usize;
                all.extend(self.bytes.get(from..from + length)?);
            }
            if all.len() > most {
                return None;
            }
            self.add(&all[start..]);
        }
        Some(all)
    }

    /// Adds data that went through as it is.
    pub fn add(&mut self, data: &[u8]) {
        for byte in data {
            self.bytes[self.next] = *byte;
            self.next = (self.next + 1) % WINDOW;
        }
    }

    /// Where the most bytes from the start of `data` are, and how many. `None` if there are too few.
    fn find(&self, data: &[u8]) -> Option<(usize, usize)> {
        let [first, second, ..] = *data else { return None };
        let mut best = None;
        let mut longest = 0;
        for start in 0..WINDOW - 1 {
            if self.bytes[start] != first || self.bytes[start + 1] != second {
                continue;
            }
            let same = self.bytes[start..].iter().zip(data).take_while(|(a, b)| a == b).count();
            if same > longest {
                longest = same;
                best = Some((start, same));
                if same == data.len() {
                    break;
                }
            }
        }
        best
    }
}

struct BitWriter {
    bytes: Vec<u8>,
    /// How many bits of the last byte aren't used yet.
    free: u32,
}

impl BitWriter {
    /// Writes the lowest `size` bits of `bits`, the highest of them first.
    fn write(&mut self, bits: u32, size: u32) {
        for index in (0..size).rev() {
            if self.free == 0 {
                self.bytes.push(0);
                self.free = u8::BITS;
            }
            self.free -= 1;
            let last = self.bytes.len() - 1;
            self.bytes[last] |= ((bits >> index & 1) as u8) << self.free;
        }
    }
}

struct BitReader<'a> {
    bytes: &'a [u8],
    /// Which bit is next.
    at: usize,
}

impl BitReader<'_> {
    fn left(&self) -> usize {
        self.bytes.len() * u8::BITS as usize - self.at
    }

    fn read(&mut self, size: u32) -> Option<u32> {
        let mut bits = 0;
        for _ in 0..size {
            let byte = self.bytes.get(self.at / u8::BITS as usize)?;
            let shift = u8::BITS as usize - 1 - self.at % u8::BITS as usize;
            bits = bits << 1 | u32::from(byte >> shift & 1);
            self.at += 1;
        }
        Some(bits)
    }

    /// Reads until the bits are one of the codes in `LENGTHS`.
    fn read_length(&mut self) -> Option<usize> {
        let mut code = 0;
        for size in 1..=LONGEST_CODE {
            code = code << 1 | self.read(1)?;
            if let Some(index) = LENGTHS.iter().position(|length| *length == (code, size)) {
                return Some(SHORTEST + index);
            }
        }
        None
    }
}
