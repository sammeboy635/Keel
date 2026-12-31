//! A `Msg` as bytes, for a link to another program.
//!
//! In memory, a message has its `Schema`, which only means something inside this program. As bytes, it has
//! the type's number instead, and the other side looks for that among the types it knows.

use std::time::Duration;

use super::bus::{Bus, NodeId, ALL_NODES};
use super::entry::LogPacket;
use super::messages::{Msg, Packed};
use super::schema::{Group, Schema};

crate::messages! { keel:
    /// `at` and `origin` are only there for the log and telemetry. Any other message arrives as the link's
    /// own, so who sent it and when would only make it longer.
    ///
    /// Only its `name` says which type of telemetry it is, so that has one too.
    ///
    /// It's what a message goes in, and not one itself, so its own number means nothing.
    0 Packet {
        1 kind: u32,
        2 payload: Vec<u8>,
        3 at: Duration,
        4 origin: NodeId,
        5 name: String,
        6 group: u32,
    }
}

impl Msg {
    /// For `Bus::pass_on` in another program.
    pub fn to_bytes(&self) -> Vec<u8> {
        let Packed { schema, payload } = self.contents.clone();
        let mut packet = Packet { group: schema.group as u32, kind: schema.kind, payload, ..Packet::default() };
        if self.is_log() || self.is_tlm() {
            packet.at = self.at;
            packet.origin = self.src;
        }
        if self.is_tlm() {
            packet.name = schema.name.to_string();
        }
        packet.to_bytes()
    }
}

impl Bus {
    /// Passes on what `to_bytes` made in another program, if it's one of these `types` and isn't
    /// malformed. A message goes to everyone, from this node. So do a log line and telemetry, which also
    /// say when that was and whose, as the other program had it.
    pub fn pass_on(&self, data: &[u8], types: &[Schema]) {
        let Ok(Packet { group, kind, payload, at, origin, name }) = Packet::decode(data) else { return };
        let is_type = |schema: &&Schema| {
            let is_named = schema.group != Group::Telemetry || schema.name == name;
            schema.group as u32 == group && schema.kind == kind && is_named
        };
        let Some(&schema) = types.iter().find(is_type) else { return };
        if schema.decode(&payload).is_err() {
            return;
        }
        let contents = Packed { schema, payload };
        if schema.group == Group::Telemetry || schema == LogPacket::SCHEMA {
            self.send_for(origin, at, contents);
        } else {
            self.send_packed(ALL_NODES, contents);
        }
    }
}
