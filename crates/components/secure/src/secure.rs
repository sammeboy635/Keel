use chacha20::cipher::{KeyIvInit, StreamCipher};
use chacha20::ChaCha20;
use hmac::{Hmac, Mac};
use keel_stream::{Layer, Received};
use sha2::Sha256;

use crate::channel::{derive, random, Random};

/// What a hello starts with, so that another version is noticed.
const HELLO: &[u8; 8] = b"KEEL-L1\0";
const ENCRYPT: &str = "keel layer encrypt";
const TAG: &str = "keel layer tag";
const TAG_LENGTH: usize = 16;

/// How many seconds the other side has to prove that it has the key.
const PATIENCE: u32 = 3;
/// If nothing has arrived for this many seconds, the other side is gone. Several `ALIVE` fit in it.
const SILENCE: u32 = 15;
/// How many seconds between each `ALIVE`.
const ALIVE_EVERY: u32 = 5;

/// What something sealed is. It's the first byte.
const PACKET: u8 = 1;
/// Proves that this side has the key, and then shows that it's still there.
const ALIVE: u8 = 2;

/// Encrypts each packet. Nobody without the key can read what's sent, change it, send anything, or send
/// something again that they recorded. They do see when packets are sent, and how long each one is.
///
/// ```ignore
/// let layers: Vec<Box<dyn Layer>> = vec![Box::new(Secure::new(key))];
/// system.spawn("port", PORT, Tcp { to: LINK, layers });
/// ```
///
/// Both sides first send random bytes, so that nothing from an old connection can be used again. What they
/// send from then on can only be made with the key and the random bytes of both. The port is open once the
/// other side has proved that it has the key.
///
/// It adds 21 bytes to each packet.
///
/// An ESP32 only makes random bytes that can't be guessed while its Wi-Fi or Bluetooth is on.
pub struct Secure {
    key: String,
    /// This side's random bytes, for this connection.
    own: Random,
    /// Once the other side has sent its random bytes.
    session: Option<Session>,
    /// Seconds since it opened.
    open_for: u32,
    /// Seconds since something from the other side arrived.
    quiet_for: u32,
}

struct Session {
    /// The other side's random bytes.
    other: Random,
    /// The number of the last packet that was sent, and of the last that arrived.
    sent: u32,
    received: u32,
}

impl Secure {
    /// Both sides need the same key. Make it long and random.
    pub fn new(key: String) -> Self {
        Self { key, own: Random::default(), session: None, open_for: 0, quiet_for: 0 }
    }

    /// Encrypts it, as `kind`, number, encrypted bytes, and tag.
    fn seal(&mut self, kind: u8, mut bytes: Vec<u8>) -> Result<Vec<u8>, String> {
        let session = self.session.as_mut().ok_or("not ready")?;
        // A number used twice would give away what's in both packets.
        session.sent = session.sent.checked_add(1).ok_or("too many packets for one connection")?;
        let way = Way { key: &self.key, from: &self.own, to: &session.other, number: session.sent };
        way.cipher().apply_keystream(&mut bytes);
        let tag = way.tag(kind, &bytes).finalize().into_bytes();
        Ok([&[kind], &way.number.to_le_bytes()[..], &bytes, &tag[..TAG_LENGTH]].concat())
    }

    /// Checks and decrypts what came after `kind`.
    fn unseal(&mut self, kind: u8, rest: &[u8]) -> Result<Vec<u8>, String> {
        let session = self.session.as_mut().ok_or("the other side skipped the start")?;
        let (number, rest) = rest.split_first_chunk().ok_or("too short")?;
        let (bytes, tag) = rest.split_last_chunk::<TAG_LENGTH>().ok_or("too short")?;
        let number = u32::from_le_bytes(*number);
        let way = Way { key: &self.key, from: &session.other, to: &self.own, number };
        if way.tag(kind, bytes).verify_truncated_left(tag).is_err() {
            let is_first = session.received == 0;
            return Err(if is_first { "wrong key" } else { "damaged on the way" }.to_string());
        }
        if number <= session.received {
            return Err("something was sent again".to_string());
        }
        session.received = number;
        let mut bytes = bytes.to_vec();
        way.cipher().apply_keystream(&mut bytes);
        Ok(bytes)
    }
}

impl Layer for Secure {
    fn opened(&mut self) -> Result<Option<Vec<u8>>, String> {
        *self = Self { own: random()?, ..Self::new(std::mem::take(&mut self.key)) };
        Ok(Some([&HELLO[..], &self.own].concat()))
    }

    fn is_ready(&self) -> bool {
        self.session.as_ref().is_some_and(|session| session.received > 0)
    }

    fn send(&mut self, packet: Vec<u8>) -> Result<Vec<u8>, String> {
        self.seal(PACKET, packet)
    }

    fn receive(&mut self, packet: Vec<u8>) -> Result<Received, String> {
        let mut received = Received::default();
        match packet.split_first() {
            Some((&kind @ (PACKET | ALIVE), rest)) => {
                let bytes = self.unseal(kind, rest)?;
                received.packet = (kind == PACKET).then_some(bytes);
            }
            _ => {
                let other = packet.strip_prefix(HELLO).and_then(|other| other.try_into().ok());
                let other: Random =
                    other.ok_or("the other side runs another version of this, or something else")?;
                // Its own would come back from someone who only repeats what they get.
                if self.session.is_some() || other == self.own {
                    return Err("the other side started in a wrong way".to_string());
                }
                self.session = Some(Session { other, sent: 0, received: 0 });
                received.answer = Some(self.seal(ALIVE, Vec::new())?);
            }
        }
        self.quiet_for = 0;
        Ok(received)
    }

    fn tick(&mut self) -> Result<Option<Vec<u8>>, String> {
        self.open_for = self.open_for.wrapping_add(1);
        self.quiet_for += 1;
        if !self.is_ready() {
            if self.open_for > PATIENCE {
                return Err("the other side didn't prove that it has the key".to_string());
            }
            return Ok(None);
        }
        if self.quiet_for > SILENCE {
            return Err("the other side is gone".to_string());
        }
        if self.open_for % ALIVE_EVERY == 0 {
            return self.seal(ALIVE, Vec::new()).map(Some);
        }
        Ok(None)
    }
}

/// One packet's way from one side to the other. What's worked out from it is different for each packet.
struct Way<'a> {
    key: &'a str,
    from: &'a Random,
    to: &'a Random,
    number: u32,
}

impl Way<'_> {
    fn cipher(&self) -> ChaCha20 {
        let parts: [&[u8]; 3] = [self.from, self.to, &self.number.to_le_bytes()];
        let key = derive(self.key, ENCRYPT, &parts).finalize().into_bytes();
        // The key is never used twice, so the cipher's own nonce can stay zero.
        ChaCha20::new(&key, &[0; 12].into())
    }

    fn tag(&self, kind: u8, sealed: &[u8]) -> Hmac<Sha256> {
        derive(self.key, TAG, &[self.from, self.to, &self.number.to_le_bytes(), &[kind], sealed])
    }
}
