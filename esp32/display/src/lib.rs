//! Shows telemetry on the small screen of a Heltec WiFi LoRa 32 V4.
//!
//! Each line shows a value of any component, such as `lora_port.rssi_dbm`, and follows it as it changes.
//! That component doesn't have to know about the screen.

mod display;
mod screen;

pub use display::{Display, DisplayCmd, DisplayEvent, DisplayParams, DisplayTlm};
pub use screen::{ScreenPins, COLUMNS, LINES};
