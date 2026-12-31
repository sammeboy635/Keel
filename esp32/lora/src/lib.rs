//! Sends and receives packets with the LoRa radio of a Heltec WiFi LoRa 32 V4.
//!
//! It's a port that moves bytes, as `Serial` and `Udp` are: see `keel-stream`. To forward messages between
//! two boards, spawn a `keel-link` `Link` first, and give this its ID.
//!
//! **Never send without an antenna:** it can destroy the radio.

mod amplifier;
mod lora;
mod radio;

pub use amplifier::AmplifierPins;
pub use lora::{Lora, LoraCmd, LoraEvent, LoraParams, LoraTlm};
pub use radio::{Bandwidth, HeltecV4, MAX_PACKET};
