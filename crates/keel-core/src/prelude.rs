//! What a component or an app normally needs: `use keel_core::prelude::*;`
//!
//! Anything rarer is imported from its own module, so the import says where it comes from.

pub use super::address::Address;
pub use super::bus::{NodeId, ALL_NODES};
pub use super::clock::Clock;
pub use super::context::{Context, Source};
pub use super::entry::{LogPacket, Severity};
pub use super::handle::Handle;
pub use super::sequence::{Sequence, Timetable};
pub use super::system::{Component, System};
pub use super::timer::Timer;

// What a component does with its `ctx`.
pub use super::bus::send;
pub use super::log::log;
pub use super::tlm::tlm;

// The tables, and the trait that gives messages `encode` and `decode`.
pub use super::bus::nodes;
pub use super::commands::commands;
pub use super::events::events;
pub use super::messages::{messages, Message, ProtoMessage, To};
pub use super::params::params;
pub use super::schema::field_type;
pub use super::sequence::timetable;
pub use super::tlm::telemetry;
