//! What uploads and the log have in common: proving that you have the key, and encryption.

use std::io::{self, Read, Write};

use chacha20::cipher::KeyIvInit;
use chacha20::ChaCha20;
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

/// Each side picks one for each connection, so that nothing from an old one can be used again.
pub type Random = [u8; 32];

/// Something that only someone with the key can work out, different for each purpose.
pub(crate) fn derive(key: &str, purpose: &str, parts: &[&[u8]]) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).expect("takes any length");
    mac.update(purpose.as_bytes());
    parts.iter().for_each(|part| mac.update(part));
    mac
}

pub(crate) fn cipher(key: &str, purpose: &str, chip: &Random, computer: &Random) -> ChaCha20 {
    // Never used twice, so the cipher's own nonce can stay zero.
    let key = derive(key, purpose, &[chip, computer]).finalize().into_bytes();
    ChaCha20::new(&key, &[0; 12].into())
}

pub(crate) fn read_array<const N: usize>(stream: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    stream.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Reads what the chip starts with: which protocol it speaks, and its random bytes.
pub(crate) fn read_hello(stream: &mut impl Read, hello: &[u8; 8]) -> Result<Random, String> {
    if read_array(stream).map_err(lost)? != *hello {
        return Err("the board runs another version of this, or something else".to_string());
    }
    read_array(stream).map_err(lost)
}

pub(crate) fn lost(error: io::Error) -> String {
    format!("connection lost: {error}")
}

/// The chip's answer to what the computer sent.
pub fn reply(stream: &mut impl Write, answer: Result<&str, &str>) -> io::Result<()> {
    let (Ok(text) | Err(text)) = answer;
    let text = &text.as_bytes()[..text.len().min(255)];
    let head = [answer.is_ok() as u8, text.len() as u8];
    stream.write_all(&[&head[..], text].concat())
}

pub(crate) fn read_reply(stream: &mut impl Read) -> Result<String, String> {
    let [accepted, length] = read_array(stream).map_err(lost)?;
    let mut bytes = vec![0; length.into()];
    stream.read_exact(&mut bytes).map_err(lost)?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if accepted == 1 {
        Ok(text)
    } else {
        Err(format!("the board refused: {text}"))
    }
}
