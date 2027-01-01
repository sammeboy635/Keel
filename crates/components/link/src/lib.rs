//! Forwards messages between two computers that both run keel, so that components on one hear what
//! those on the other send.
//!
//! A `Link` says what to send and receive, and its port moves the bytes. Spawn both on each side:
//!
//! ```ignore
//! let link = Link {
//!     port: LINK_PORT,
//!     send: vec![
//!         subscribe::<Position>().from(GNSS),
//!         subscribe::<Battery>(),
//!     ],
//!     receive: vec![Target::SCHEMA],
//! };
//! system.spawn("link", LINK, link);
//! system.spawn("link_port", LINK_PORT, Udp { to: LINK });
//! ```
//!
//! The port can be anything that sends and receives whole packets as `StreamBytes`: `keel-stream`'s `Udp`,
//! or the ESP32's `Lora`. `Serial` and `Tcp` only do that with their `packets` param on, which both
//! sides need:
//!
//! ```ignore
//! system.spawn("link_port", LINK_PORT, Serial { to: LINK }.with(|params| params.packets = true));
//! ```

mod link;

pub use link::{Link, LinkEvent};
