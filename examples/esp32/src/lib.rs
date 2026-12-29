//! What the computer and the chip must agree on to update a program over the network, and to read
//! its log. Both use this.

mod link;
pub mod secrets;
pub mod upload;
pub mod watch;

pub use link::{reply, Random};
