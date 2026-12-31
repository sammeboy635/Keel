//! What the computer and the chip must agree on to update a program over the network, and to read
//! its log and use its console. Both use this.

pub mod secrets;
pub mod upload;
pub mod watch;

/// Where the chip's console listens, for a `SecureTcp`.
pub const CONSOLE_PORT: u16 = 3234;
