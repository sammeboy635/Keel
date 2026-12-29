//! What the computer and the chip must agree on to update a program over the network, and to read
//! its log and use its console. Both use this.

mod link;
pub mod remote;
pub mod secrets;
pub mod upload;
pub mod watch;

pub use link::{reply, Random};
