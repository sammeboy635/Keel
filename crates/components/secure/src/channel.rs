//! Proving over a connection that you have the key, and encryption. One side calls, and the other listens.

use std::io::{self, Read, Write};
use std::ops::RangeInclusive;

use chacha20::cipher::{KeyIvInit, StreamCipher};
use chacha20::ChaCha20;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

/// Each side picks one for each connection, so that nothing from an old one can be used again.
pub type Random = [u8; 32];

/// The most bytes in one piece.
pub const LONGEST: usize = u16::MAX as usize;

/// Truly random, on an ESP32 only while its Wi-Fi or Bluetooth is on.
pub fn random() -> Result<Random, String> {
    let mut random = Random::default();
    getrandom::fill(&mut random).map_err(|error| format!("no random numbers: {error}"))?;
    Ok(random)
}

/// Something that only someone with the key can work out, different for each purpose.
pub fn derive(key: &str, purpose: &str, parts: &[&[u8]]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("takes any length");
    mac.update(purpose.as_bytes());
    parts.iter().for_each(|part| mac.update(part));
    mac
}

pub fn cipher(key: &str, purpose: &str, listener: &Random, caller: &Random) -> ChaCha20 {
    // Never used twice, so the cipher's own nonce can stay zero.
    let key = derive(key, purpose, &[listener, caller]).finalize().into_bytes();
    ChaCha20::new(&key, &[0; 12].into())
}

/// A new connection, once the caller has proved that it has the key.
pub struct Proved<'a> {
    pub key: &'a str,
    pub listener: Random,
    pub caller: Random,
}

impl<'a> Proved<'a> {
    /// The caller's side. Also returns what the listener said.
    pub fn start(
        stream: &mut (impl Read + Write),
        hello: &[u8; 8],
        purpose: &str,
        key: &'a str,
        caller: Random,
    ) -> Result<(Self, String), String> {
        let listener = read_hello(stream, hello)?;
        let proof = derive(key, purpose, &[&listener, &caller]).finalize().into_bytes();
        stream.write_all(&[&caller[..], &proof].concat()).map_err(lost)?;
        let answer = read_reply(stream)?;
        Ok((Self { key, listener, caller }, answer))
    }

    /// The listener's side. It says `answer` if the key is right.
    pub fn accept(
        stream: &mut (impl Read + Write),
        hello: &[u8; 8],
        purpose: &str,
        key: &'a str,
        listener: Random,
        answer: &str,
    ) -> Result<Self, String> {
        stream.write_all(&[&hello[..], &listener].concat()).map_err(lost)?;
        let caller: Random = read_array(stream).map_err(lost)?;
        let proof: [u8; 32] = read_array(stream).map_err(lost)?;
        if derive(key, purpose, &[&listener, &caller]).verify_slice(&proof).is_err() {
            let error = "wrong key";
            let _ = reply(stream, Err(error));
            return Err(error.to_string());
        }
        reply(stream, Ok(answer)).map_err(lost)?;
        Ok(Self { key, listener, caller })
    }
}

/// One direction of a connection, as pieces of up to 64 KB. Each is encrypted, and has a tag that
/// shows that it wasn't changed.
pub struct Sealed {
    key: String,
    purpose: &'static str,
    /// The random bytes of both.
    both: [Random; 2],
    cipher: ChaCha20,
    /// Pieces so far, so that none can be left out or repeated on the way.
    count: u32,
}

impl Sealed {
    /// `encrypt` and `tag` are its purposes, which nothing else may have.
    pub fn new(link: &Proved, encrypt: &str, tag: &'static str) -> Self {
        let Proved { key, listener, caller } = *link;
        let cipher = cipher(key, encrypt, &listener, &caller);
        Self { key: key.to_string(), purpose: tag, both: [listener, caller], cipher, count: 0 }
    }

    fn tag(&mut self, sealed: &[u8]) -> Hmac<Sha256> {
        self.count = self.count.wrapping_add(1);
        let [listener, caller] = &self.both;
        derive(&self.key, self.purpose, &[listener, caller, &self.count.to_le_bytes(), sealed])
    }

    pub fn send(&mut self, stream: &mut impl Write, mut bytes: Vec<u8>) -> io::Result<()> {
        let length = u16::try_from(bytes.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
        self.cipher.apply_keystream(&mut bytes);
        let tag = self.tag(&bytes).finalize().into_bytes();
        stream.write_all(&[&length.to_le_bytes()[..], &bytes, &tag].concat())
    }

    /// Waits for the next piece. Anything of another length is refused before reading it.
    pub fn receive(
        &mut self,
        stream: &mut impl Read,
        lengths: RangeInclusive<usize>,
    ) -> Result<Vec<u8>, String> {
        let length = u16::from_le_bytes(read_array(stream).map_err(lost)?).into();
        if !lengths.contains(&length) {
            return Err("damaged on the way".to_string());
        }
        let mut bytes = vec![0; length];
        stream.read_exact(&mut bytes).map_err(lost)?;
        let tag: [u8; 32] = read_array(stream).map_err(lost)?;
        self.tag(&bytes).verify_slice(&tag).map_err(|_| "damaged on the way")?;
        self.cipher.apply_keystream(&mut bytes);
        Ok(bytes)
    }
}

pub fn read_array<const N: usize>(stream: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    stream.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Reads what the listener starts with: which protocol it speaks, and its random bytes.
pub fn read_hello(stream: &mut impl Read, hello: &[u8; 8]) -> Result<Random, String> {
    if read_array(stream).map_err(lost)? != *hello {
        return Err("the other side runs another version of this, or something else".to_string());
    }
    read_array(stream).map_err(lost)
}

pub fn lost(error: io::Error) -> String {
    match error.kind() {
        io::ErrorKind::UnexpectedEof => "the other side hung up".to_string(),
        _ => format!("connection lost: {error}"),
    }
}

/// The listener's answer to what the caller sent.
pub fn reply(stream: &mut impl Write, answer: Result<&str, &str>) -> io::Result<()> {
    let (Ok(text) | Err(text)) = answer;
    let text = &text.as_bytes()[..text.len().min(255)];
    let head = [answer.is_ok() as u8, text.len() as u8];
    stream.write_all(&[&head[..], text].concat())
}

pub fn read_reply(stream: &mut impl Read) -> Result<String, String> {
    let [accepted, length] = read_array(stream).map_err(lost)?;
    let mut bytes = vec![0; length.into()];
    stream.read_exact(&mut bytes).map_err(lost)?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if accepted == 1 {
        Ok(text)
    } else {
        Err(format!("the other side refused: {text}"))
    }
}
