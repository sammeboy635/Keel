//! Reads a chip's log over the network, for someone with the key.
//!
//! The chip sends `HELLO` and random bytes. The computer sends its own, and proof of the key. If the
//! chip accepts that, it sends lines until one of them hangs up.

use std::io::{self, Read, Write};
use std::time::Duration;

use keel_secure::channel::{Proved, Random, Sealed};

/// Where the chip listens.
pub const PORT: u16 = 3233;

/// If nothing has arrived for this long, not even an empty line, the chip is gone.
pub const SILENCE: Duration = Duration::from_secs(15);

const HELLO: &[u8; 8] = b"KEEL-LG1";
const PROOF: &str = "keel watch";
/// Longer lines are cut off.
const LONGEST: usize = 1024;

/// One end of a connection that sends a log.
pub struct Watch {
    /// A name for the chip's current start, because it numbers its lines from there.
    pub boot: String,
    lines: Sealed,
}

impl Watch {
    fn new(link: &Proved, boot: String) -> Self {
        Self { boot, lines: Sealed::new(link, "keel encrypt log", "keel line") }
    }

    /// The computer's side.
    pub fn start(
        stream: &mut (impl Read + Write),
        key: &str,
        random: Random,
    ) -> Result<Self, String> {
        let (link, boot) = Proved::start(stream, HELLO, PROOF, key, random)?;
        Ok(Self::new(&link, boot))
    }

    /// The chip's side.
    pub fn accept(
        stream: &mut (impl Read + Write),
        key: &str,
        random: Random,
        boot: &str,
    ) -> Result<Self, String> {
        let link = Proved::accept(stream, HELLO, PROOF, key, random, boot)?;
        Ok(Self::new(&link, boot.to_string()))
    }

    /// Sends line `number`. An empty one only shows that the chip is still there.
    pub fn send_line(&mut self, stream: &mut impl Write, number: u32, text: &str) -> io::Result<()> {
        let mut line = number.to_le_bytes().to_vec();
        line.extend(text.bytes().take(LONGEST));
        self.lines.send(stream, line)
    }

    /// Waits for a line. `None` if it was empty.
    pub fn next_line(&mut self, stream: &mut impl Read) -> Result<Option<(u32, String)>, String> {
        let line = self.lines.receive(stream, 4..=4 + LONGEST)?;
        let (number, text) = line.split_at(4);
        let number = u32::from_le_bytes([number[0], number[1], number[2], number[3]]);
        let text = String::from_utf8_lossy(text).into_owned();
        Ok((!text.is_empty()).then_some((number, text)))
    }
}
