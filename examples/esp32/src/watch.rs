//! Reads a chip's log over the network, for someone with the key.
//!
//! The chip sends `HELLO` and random bytes. The computer sends its own, and proof of the key. If the
//! chip accepts that, it sends lines until one of them hangs up. Each is encrypted, and has a tag
//! that shows that it wasn't changed.

use std::io::{self, Read, Write};
use std::time::Duration;

use chacha20::cipher::StreamCipher;
use chacha20::ChaCha20;
use hmac::Mac;

use crate::link::{cipher, derive, lost, read_array, read_hello, read_reply, reply, Random};

/// Where the chip listens.
pub const PORT: u16 = 3233;

/// If nothing has arrived for this long, not even an empty line, the chip is gone.
pub const SILENCE: Duration = Duration::from_secs(15);

const HELLO: &[u8; 8] = b"KEEL-LG1";
/// Longer lines are cut off.
const LONGEST: usize = 1024;

/// One end of a connection that sends a log.
pub struct Watch {
    /// A name for the chip's current start, because it numbers its lines from there.
    pub boot: String,
    key: String,
    /// The random bytes of both.
    both: [Random; 2],
    cipher: ChaCha20,
    /// Lines so far, so that none can be left out or repeated on the way.
    count: u32,
}

impl Watch {
    fn new(boot: String, key: &str, chip: Random, computer: Random) -> Self {
        let cipher = cipher(key, "keel encrypt log", &chip, &computer);
        Self { boot, key: key.to_string(), both: [chip, computer], cipher, count: 0 }
    }

    /// The computer's side.
    pub fn start(
        stream: &mut (impl Read + Write),
        key: &str,
        random: Random,
    ) -> Result<Self, String> {
        let chip = read_hello(stream, HELLO)?;
        let proof = derive(key, "keel watch", &[&chip, &random]).finalize().into_bytes();
        stream.write_all(&[&random[..], &proof].concat()).map_err(lost)?;
        let boot = read_reply(stream)?;
        Ok(Self::new(boot, key, chip, random))
    }

    /// The chip's side.
    pub fn accept(
        stream: &mut (impl Read + Write),
        key: &str,
        random: Random,
        boot: &str,
    ) -> Result<Self, String> {
        stream.write_all(&[&HELLO[..], &random].concat()).map_err(lost)?;
        let computer: Random = read_array(stream).map_err(lost)?;
        let proof: [u8; 32] = read_array(stream).map_err(lost)?;
        if derive(key, "keel watch", &[&random, &computer]).verify_slice(&proof).is_err() {
            let error = "wrong UPDATE_KEY";
            let _ = reply(stream, Err(error));
            return Err(error.to_string());
        }
        reply(stream, Ok(boot)).map_err(lost)?;
        Ok(Self::new(boot.to_string(), key, random, computer))
    }

    fn tag(&mut self, sealed: &[u8]) -> Hmac {
        self.count = self.count.wrapping_add(1);
        let [chip, computer] = &self.both;
        derive(&self.key, "keel line", &[chip, computer, &self.count.to_le_bytes(), sealed])
    }

    /// Sends line `number`. An empty one only shows that the chip is still there.
    pub fn send_line(&mut self, stream: &mut impl Write, number: u32, text: &str) -> io::Result<()> {
        let mut sealed = number.to_le_bytes().to_vec();
        sealed.extend(text.bytes().take(LONGEST));
        self.cipher.apply_keystream(&mut sealed);
        let tag = self.tag(&sealed).finalize().into_bytes();
        let length = (sealed.len() as u16).to_le_bytes();
        stream.write_all(&[&length[..], &sealed, &tag].concat())
    }

    /// Waits for a line. `None` if it was empty.
    pub fn next_line(&mut self, stream: &mut impl Read) -> Result<Option<(u32, String)>, String> {
        let length = u16::from_le_bytes(read_array(stream).map_err(lost)?).into();
        if !(4..=4 + LONGEST).contains(&length) {
            return Err("damaged on the way".to_string());
        }
        let mut sealed = vec![0; length];
        stream.read_exact(&mut sealed).map_err(lost)?;
        let tag: [u8; 32] = read_array(stream).map_err(lost)?;
        self.tag(&sealed).verify_slice(&tag).map_err(|_| "damaged on the way")?;
        self.cipher.apply_keystream(&mut sealed);
        let (number, text) = sealed.split_at(4);
        let number = u32::from_le_bytes([number[0], number[1], number[2], number[3]]);
        let text = String::from_utf8_lossy(text).into_owned();
        Ok((!text.is_empty()).then_some((number, text)))
    }
}

type Hmac = hmac::Hmac<sha2::Sha256>;
