//! Ports that devices stream bytes over, as components.
//!
//! A port only moves bytes. It sends those that arrive to one component, as `StreamBytes`, and passes
//! on the `StreamBytes` that it's sent to its device. The other component knows what they mean, but
//! not what kind of port they came from:
//!
//! ```ignore
//! system.spawn("gnss", GNSS, Gps { port: GNSS_PORT });
//! system.spawn("gnss_port", GNSS_PORT, Serial { to: GNSS });
//! ```
//!
//! For a device on the network, spawn a `Udp` instead, and nothing else changes.
//!
//! That component lists `Received(Msg<StreamBytes>) to self` to hear all of its ports, told apart by
//! `received.src`, or `FromRadio(Msg<StreamBytes>) from Gps.radio` to hear one of them. If it matters when a
//! port opens or closes, for example to set the device up, it also lists `StreamStatus`.

mod bytes;
mod connection;
mod port;
mod serial;
mod udp;

pub use bytes::{StreamBytes, StreamStatus};
pub use connection::{StreamCmd, StreamTlm};
pub use serial::{Serial, SerialEvent, SerialParams};
pub use udp::{Udp, UdpEvent, UdpParams};
