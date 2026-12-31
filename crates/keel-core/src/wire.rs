//! A `Msg` as bytes, for a link to another program.
//!
//! In memory, a message has its `Schema`, which only means something inside this program. As bytes, it has
//! the type's number instead, and the other side looks for that among the types it knows.

use std::time::Duration;

use super::bus::{Bus, ALL_NODES};
use super::messages::{Msg, Packed};
use super::schema::Schema;
use super::tlm::TELEMETRY;

crate::messages! {
    /// `at` and `source` are only there for the log and telemetry. Any other message arrives as the link's
    /// own, so who sent it and when would only make it longer.
    ///
    /// All telemetry has the same `kind`, so it also has the type's `name`.
    0 Packet { 1 kind: u32, 2 payload: Vec<u8>, 3 at: Duration, 4 source: String, 5 name: String }
}

impl Msg {
    /// For `Bus::pass_on` in another program.
    pub fn to_bytes(&self) -> Vec<u8> {
        let Packed { schema, payload } = self.contents.clone();
        let mut packet = Packet { kind: schema.kind, payload, ..Packet::default() };
        if self.is_log() || self.is_tlm() {
            packet.at = self.at;
            packet.source = self.source.to_string();
        }
        if self.is_tlm() {
            packet.name = schema.name.to_string();
        }
        packet.to_bytes()
    }
}

impl Bus {
    /// Passes on what `Msg::to_bytes` made in another program, if it's one of these `types` and isn't
    /// malformed. A message goes to everyone, from this node. A log line and telemetry
    /// still say when that was and whose, as the other program had it.
    pub fn pass_on(&self, data: &[u8], types: &[Schema]) {
        let Ok(Packet { kind, payload, at, source, name }) = Packet::decode(data) else { return };
        let is_type = |schema: &&Schema| {
            schema.kind == kind && (kind != TELEMETRY || schema.name == name)
        };
        let Some(&schema) = types.iter().find(is_type) else { return };
        if schema.decode(&payload).is_err() {
            return;
        }
        let contents = Packed { schema, payload };
        // Only the log and telemetry have one.
        if source.is_empty() {
            self.send_packed(ALL_NODES, contents);
        } else {
            self.send_for(source, at, contents);
        }
    }
}
