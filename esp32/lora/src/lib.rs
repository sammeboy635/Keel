//! Sends and receives packets with the LoRa radio of a Heltec WiFi LoRa 32 V4.
//!
//! Any component can send one with `send!(ctx, LORA, LoraSend { data, number })`. It gets those that
//! arrive by listing `Heard(Msg<LoraReceived>) from bus`, and hears what became of its own by listing
//! `Sent(Msg<LoraSent>) from bus`.
//!
//! **Never send without an antenna:** it can destroy the radio.

mod amplifier;
mod lora;
mod ping;
mod radio;

pub use amplifier::AmplifierPins;
pub use lora::{Lora, LoraCmd, LoraEvent, LoraParams, LoraReceived, LoraSend, LoraSent, LoraTlm};
pub use ping::{LoraPing, LoraPingCmd, LoraPingEvent, LoraPingParams, LoraPingTlm};
pub use radio::{Bandwidth, HeltecV4, MAX_PACKET};
