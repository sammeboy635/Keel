//! `Secure` is a layer that encrypts what goes through a port of `keel-stream`.
//!
//! `SecureTcp` is an older port that has its own encryption, to another program that has the same key. Nobody without it can read what's sent, change it, or
//! send anything:
//!
//! ```ignore
//! // One program waits for the other:
//! let side = Side::Listen { port: 3234 };
//! // The other connects to it:
//! let side = Side::Connect { address: "192.168.1.50:3234".to_string() };
//!
//! system.spawn("link", LINK, Link { port: PORT, forward });
//! system.spawn("port", PORT, SecureTcp { to: LINK, key, side });
//! ```
//!
//! `channel` is what they're made of, for programs that need the same without a component.

pub mod channel;
mod secure;
mod tcp;

pub use secure::Secure;
pub use tcp::{SecureTcp, SecureTcpEvent, Side};
