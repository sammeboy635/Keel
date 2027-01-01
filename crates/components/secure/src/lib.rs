//! `Secure` is a layer for a port of `keel-stream` to another program that has the same key. Nobody without it
//! can read what's sent, change it, or send anything:
//!
//! ```ignore
//! let layers: Vec<Box<dyn Layer>> = vec![Box::new(Secure::new(key))];
//! // One program waits for the other:
//! let port = Tcp { to: LINK, layers }.with(|params| params.listen = 3234);
//! // The other connects to it:
//! let port = Tcp { to: LINK, layers }.with(|params| params.address = "192.168.1.50:3234".to_string());
//!
//! system.spawn("link", LINK, Link { port: PORT, send, receive });
//! system.spawn("port", PORT, port);
//! ```
//!
//! `channel` has the parts for programs that need the same without a port, such as to send an update.

pub mod channel;
mod secure;

pub use secure::Secure;
