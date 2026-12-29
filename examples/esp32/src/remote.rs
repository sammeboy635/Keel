//! Types lines into a chip's console over the network, for someone with the key.
//!
//! It starts like `watch`. Then the computer sends lines, and the chip answers each before it
//! reads the next.

use std::io::{self, Read, Write};
use std::time::Duration;

use crate::link::{Proved, Random, Sealed};

/// Where the chip listens.
pub const PORT: u16 = 3234;

/// If the other side has sent nothing for this long, it's gone. The computer sends an empty line
/// more often than this.
pub const SILENCE: Duration = Duration::from_secs(15);

const HELLO: &[u8; 8] = b"KEEL-CN1";
const PROOF: &str = "keel console";
/// Longer lines aren't sent.
const LONGEST_LINE: usize = 1024;
/// Longer answers are cut off.
const LONGEST_ANSWER: usize = 60_000;

/// What the console said: `Err` if it refused the line.
pub type Answer = Result<String, String>;

/// One end of a connection to a console.
pub struct Remote {
    lines: Sealed,
    answers: Sealed,
}

impl Remote {
    fn new(link: &Proved) -> Self {
        Self {
            lines: Sealed::new(link, "keel encrypt command", "keel command"),
            answers: Sealed::new(link, "keel encrypt answer", "keel answer"),
        }
    }

    /// The computer's side.
    pub fn start(
        stream: &mut (impl Read + Write),
        key: &str,
        random: Random,
    ) -> Result<Self, String> {
        Proved::start(stream, HELLO, PROOF, key, random).map(|(link, _)| Self::new(&link))
    }

    /// The chip's side.
    pub fn accept(
        stream: &mut (impl Read + Write),
        key: &str,
        random: Random,
    ) -> Result<Self, String> {
        Proved::accept(stream, HELLO, PROOF, key, random, "").map(|link| Self::new(&link))
    }

    /// Sends a line and waits for its answer. The outer error means that the connection is lost, and
    /// the line may or may not have run.
    pub fn ask(&mut self, stream: &mut (impl Read + Write), line: &str) -> Result<Answer, String> {
        if line.len() > LONGEST_LINE {
            return Ok(Err(format!("Longer than {LONGEST_LINE} bytes")));
        }
        self.lines.send(stream, line.into()).map_err(crate::link::lost)?;
        let answer = self.answers.receive(stream, 1..=1 + LONGEST_ANSWER)?;
        let text = String::from_utf8_lossy(&answer[1..]).into_owned();
        Ok(if answer[0] == 1 { Ok(text) } else { Err(text) })
    }

    /// Waits for the computer's next line.
    pub fn next_line(&mut self, stream: &mut impl Read) -> Result<String, String> {
        let line = self.lines.receive(stream, 0..=LONGEST_LINE)?;
        Ok(String::from_utf8_lossy(&line).into_owned())
    }

    /// Answers the last line.
    pub fn answer(&mut self, stream: &mut impl Write, answer: &Answer) -> io::Result<()> {
        let (Ok(text) | Err(text)) = answer;
        let mut bytes = vec![u8::from(answer.is_ok())];
        bytes.extend(text.bytes().take(LONGEST_ANSWER));
        self.answers.send(stream, bytes)
    }
}
