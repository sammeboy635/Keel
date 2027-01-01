//! Proving over a connection that you have the key, and encryption. One side calls, and the other listens.

use std::io::{self, Read, Write};

use chacha20::cipher::KeyIvInit;
use chacha20::ChaCha20;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

/// Each side picks one for each connection, so that nothing from an old one can be used again.
pub type Random = [u8; 32];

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
