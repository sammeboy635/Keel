//! Sends and receives packets with the LoRa radio of a Heltec WiFi LoRa 32 V4.
//!
//! Any component can send one with `send!(ctx, LORA, LoraSend { data })`, and gets those that arrive
//! by listing `Heard(LoraReceived) from bus`.
//!
//! **Never send without an antenna:** it can destroy the radio.

mod amplifier;
mod lora;
mod radio;

pub use amplifier::AmplifierPins;
pub use lora::{Lora, LoraCmd, LoraEvent, LoraParams, LoraReceived, LoraSend, LoraTlm};
pub use radio::{Bandwidth, HeltecV4, MAX_PACKET};
