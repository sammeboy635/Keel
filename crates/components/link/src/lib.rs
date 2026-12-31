//! Forwards messages between two computers that both run keel, so that components on one hear what
//! those on the other send.
//!
//! A `Link` says what to forward, and its port moves the bytes. Spawn both on each side:
//!
//! ```ignore
//! let link = Link {
//!     port: LINK_PORT,
//!     forward: vec![
//!         forward::<Position>().from(GNSS).every(Duration::from_secs(1)),
//!         forward::<Battery>().from(BOARD),
//!     ],
//! };
//! system.spawn("link", LINK, link);
//! system.spawn("link_port", LINK_PORT, Udp { to: LINK });
//! ```
//!
//! The port can be anything that sends and receives whole packets as `StreamBytes`: `keel-stream`'s `Udp`,
//! or the ESP32's `Lora`. **Not `Serial` yet:** there, one `StreamBytes` can hold part of a message or
//! several, and nothing marks where each one ends.

mod link;

pub use link::{forward, Forward, Link, LinkEvent};
