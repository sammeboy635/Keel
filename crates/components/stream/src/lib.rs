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
//! For a device on the network, spawn a `Udp` or `Tcp` instead, and nothing else changes.
//!
//! That component lists `Received(Msg<StreamBytes>)` to hear all of its ports, told apart by
//! `received.src`, or `FromRadio(Msg<StreamBytes>) from Gps.radio` to hear one of them. If it matters when a
//! port opens or closes, for example to set the device up, it also lists `StreamStatus`.
//!
//! `Serial` and `Tcp` don't keep each `StreamBytes` whole. Between two programs that both run keel, turn on
//! their `packets` param on both sides.
//!
//! A `Tcp` can also have layers, which change each packet on its way, such as
//! `Compress`, or `Secure` from `keel-secure`.

mod bytes;
mod compress;
mod connection;
mod layer;
mod packets;
mod port;
mod serial;
mod tamp;
mod tcp;
mod udp;

pub use bytes::{StreamBytes, StreamStatus};
pub use compress::Compress;
pub use connection::{StreamCmd, StreamTlm};
pub use layer::{Layer, Received, Sizes};
pub use serial::{Serial, SerialEvent, SerialParams};
pub use tcp::{Tcp, TcpEvent, TcpParams};
pub use udp::{Udp, UdpEvent, UdpParams};
