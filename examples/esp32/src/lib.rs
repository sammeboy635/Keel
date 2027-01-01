//! What the computer and the chip must agree on to update a program over the network, and to read
//! its log and use its console. Both use this.

pub mod secrets;
pub mod upload;

/// Where the chip's link listens, for a `Tcp` with `Compress` and `Secure`. It has the log and the console.
pub const CONSOLE_PORT: u16 = 3234;
