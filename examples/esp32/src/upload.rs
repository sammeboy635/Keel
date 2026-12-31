//! Sends a program over the network, to a chip that only accepts it from someone with the key.
//!
//! | Step | From     | What                                                                      |
//! |------|----------|---------------------------------------------------------------------------|
//! | 1    | chip     | `HELLO`, then random bytes, so that an old upload can't be repeated       |
//! | 2    | computer | its own random bytes, the program's size and hash, and proof of the key   |
//! | 3    | chip     | whether it accepts that. Nothing has been written before this             |
//! | 4    | computer | the program, encrypted, because it holds the Wi-Fi password and the key   |
//! | 5    | chip     | whether the program arrived intact and will be started                    |

use std::io::{Read, Write};

use chacha20::cipher::StreamCipher;
use chacha20::ChaCha20;
use hmac::Mac;
use sha2::{Digest, Sha256};

use keel_secure::channel::{cipher, derive, lost, read_array, read_hello, read_reply, Random};

/// Where the chip listens.
pub const PORT: u16 = 3232;

const HELLO: &[u8; 8] = b"KEEL-UP1";
const CHUNK: usize = 4096;

/// The computer's side. `sent` is told how many bytes have been sent so far. Returns what the chip
/// says about it.
pub fn send(
    stream: &mut (impl Read + Write),
    key: &str,
    random: Random,
    program: &[u8],
    mut sent: impl FnMut(usize),
) -> Result<String, String> {
    let chip = read_hello(stream, HELLO)?;
    let size = u32::try_from(program.len()).map_err(|_| "the program is too big")?.to_le_bytes();
    let hash = Sha256::digest(program);
    let proof = derive(key, "keel offer", &[&chip, &random, &size, &hash]).finalize().into_bytes();
    let offer = [&random[..], &size, &hash, &proof].concat();
    stream.write_all(&offer).map_err(lost)?;
    read_reply(stream)?;

    let mut cipher = cipher(key, "keel encrypt", &chip, &random);
    let mut done = 0;
    for part in program.chunks(CHUNK) {
        let mut part = part.to_vec();
        cipher.apply_keystream(&mut part);
        stream.write_all(&part).map_err(lost)?;
        done += part.len();
        sent(done);
    }
    read_reply(stream)
}

/// A program that someone with the key wants to send.
pub struct Offer {
    pub size: usize,
    hash: [u8; 32],
    cipher: ChaCha20,
}

impl Offer {
    /// The chip's side, until step 2. An error means that nothing should be written.
    pub fn read(
        stream: &mut (impl Read + Write),
        key: &str,
        random: Random,
    ) -> Result<Self, String> {
        stream.write_all(&[&HELLO[..], &random].concat()).map_err(lost)?;
        let computer: Random = read_array(stream).map_err(lost)?;
        let size: [u8; 4] = read_array(stream).map_err(lost)?;
        let hash: [u8; 32] = read_array(stream).map_err(lost)?;
        let proof: [u8; 32] = read_array(stream).map_err(lost)?;
        derive(key, "keel offer", &[&random, &computer, &size, &hash])
            .verify_slice(&proof)
            .map_err(|_| "wrong UPDATE_KEY")?;
        let size = u32::from_le_bytes(size) as usize;
        Ok(Self { size, hash, cipher: cipher(key, "keel encrypt", &random, &computer) })
    }

    /// Gives each part of the program to `write`. Only start the program if this returns `Ok`.
    pub fn receive(
        mut self,
        stream: &mut impl Read,
        mut write: impl FnMut(&[u8]) -> Result<(), String>,
    ) -> Result<(), String> {
        let mut buffer = vec![0; CHUNK];
        let mut hash = Sha256::new();
        let mut left = self.size;
        while left > 0 {
            let part = &mut buffer[..left.min(CHUNK)];
            stream.read_exact(part).map_err(lost)?;
            self.cipher.apply_keystream(part);
            hash.update(&part);
            write(part)?;
            left -= part.len();
        }
        let intact = hash.finalize()[..] == self.hash;
        intact.then_some(()).ok_or("the program was damaged on the way".to_string())
    }
}
