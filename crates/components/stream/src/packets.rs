//! Keeps packets whole over a port that only carries bytes, such as `Serial` or `Tcp`: it marks where each
//! one ends, and adds a checksum.

use std::mem;

/// The most bytes in one packet.
pub const LONGEST: usize = 65_535;
/// How many more there can be once layers have changed it.
const LAYERS: usize = 1_024;
/// Between packets, and nowhere in them.
const END: u8 = 0;
/// The most bytes in a row that `pack` can write without an `END`.
const LONGEST_RUN: usize = 254;
/// How a full run without an `END` after it starts.
const FULL_RUN: u8 = 255;
const CHECKSUM: usize = 4;
const LONGEST_CHECKED: usize = LONGEST + LAYERS + CHECKSUM;
/// The most bytes that one packet takes on the way, with its checksum and the starts of its runs.
const LONGEST_PACKED: usize = LONGEST_CHECKED + LONGEST_CHECKED / LONGEST_RUN + 1;

/// Collects the bytes that arrive until a packet is complete.
#[derive(Default)]
pub struct Arriving {
    /// What arrived of the next packet.
    packed: Vec<u8>,
}

impl Arriving {
    /// The packets that `data` completes, for `unpack`.
    pub fn add(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        let mut complete = Vec::new();
        for byte in data {
            if *byte != END {
                // One byte too many is enough to see that it's too long.
                if self.packed.len() <= LONGEST_PACKED {
                    self.packed.push(*byte);
                }
            } else if !self.packed.is_empty() {
                complete.push(mem::take(&mut self.packed));
            }
        }
        complete
    }
}

/// Adds a checksum, and writes it all without an `END`, so that an `END` can mark where it ends.
///
/// This is COBS: the data is split into the runs of bytes between its zeros, and each run starts with its
/// length plus 1 instead. It adds 1 byte, and 1 more for every 254 bytes without a zero.
pub fn pack(data: &[u8]) -> Vec<u8> {
    let checked = [data, &checksum(data)].concat();
    // Ends whatever came before, such as text that a board prints when it starts.
    let mut packed = vec![END];
    for mut run in checked.split(|byte| *byte == END) {
        while let Some((full, rest)) = run.split_at_checked(LONGEST_RUN) {
            packed.push(FULL_RUN);
            packed.extend(full);
            run = rest;
        }
        packed.push(run.len() as u8 + 1);
        packed.extend(run);
    }
    packed.push(END);
    packed
}

/// What was packed, without the `END`s around it. `None` if it's damaged.
pub fn unpack(mut packed: &[u8]) -> Option<Vec<u8>> {
    let mut checked = Vec::with_capacity(packed.len());
    while let Some((&start, rest)) = packed.split_first() {
        let (run, rest) = rest.split_at_checked(usize::from(start).checked_sub(1)?)?;
        checked.extend(run);
        // The last run has no zero after it.
        if start != FULL_RUN && !rest.is_empty() {
            checked.push(END);
        }
        packed = rest;
    }
    let length = checked.len().checked_sub(CHECKSUM)?;
    let sum = checked.split_off(length);
    (length <= LONGEST + LAYERS && sum == checksum(&checked)).then_some(checked)
}

/// CRC-32, as in Ethernet and zip files.
fn checksum(data: &[u8]) -> [u8; CHECKSUM] {
    let mut sum = u32::MAX;
    for byte in data {
        sum ^= u32::from(*byte);
        for _ in 0..8 {
            let is_odd = sum & 1 == 1;
            sum >>= 1;
            if is_odd {
                sum ^= 0xEDB8_8320;
            }
        }
    }
    (!sum).to_le_bytes()
}
