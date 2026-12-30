//! Declarative proto3 messages, and `Message`, which carries one from its sender.

use std::time::Duration;

use super::bus::NodeId;
use super::error::Malformed;
use super::schema::Schema;

/// Implemented by `messages!`.
pub trait ProtoMessage: Sized {
    /// Its number on the wire. 0 if it isn't sent on the bus.
    const KIND: u32;
    /// Its name and fields.
    const SCHEMA: Schema;

    /// Encodes it as proto3.
    fn to_bytes(&self) -> Vec<u8>;
    /// Decodes proto3 bytes. Fields it doesn't know are skipped.
    fn decode(data: &[u8]) -> Result<Self, Malformed>;
}

/// Where a message is going.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum To {
    /// Another component, over the bus.
    Node(NodeId),
    /// The log, as a `LogPacket`.
    Log,
    /// Whoever wants the sender's latest telemetry.
    Tlm,
    /// Every component that wants to know that a param was set, over the bus, as a `ParamChange`.
    Param,
}

/// Anything a component sent: a message to another one, a log line, telemetry, or a param change.
///
/// Those sent to a component arrive as its `Msg`, or decoded with `from bus`. Components that list
/// `Recorded` in `events!` get everything.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    /// When it was sent: the time since the system's clock read zero.
    pub at: Duration,
    /// The instance that sent it.
    pub source: &'static str,
    /// That instance's node ID, for replying. `ALL_NODES` if it can't get replies.
    pub node: NodeId,
    /// Where it was going.
    pub to: To,
    /// What kind it is, and how to read `payload`.
    pub schema: Schema,
    /// The contents, encoded as proto3.
    pub payload: Vec<u8>,
}

impl Message {
    /// The contents as an `M`, or `None` if it's another kind of message or malformed.
    pub fn decode<M: ProtoMessage>(&self) -> Option<M> {
        (self.schema == M::SCHEMA).then(|| M::decode(&self.payload).ok())?
    }

    /// A name for this stream of messages, such as `/nav_pinger/PingMsg`.
    pub fn topic(&self) -> String {
        match self.to {
            To::Node(_) => format!("/{}/{}", self.source, self.schema.name),
            To::Log => "/log".to_string(),
            To::Tlm => format!("/{}/tlm", self.source),
            To::Param => format!("/{}/param", self.source),
        }
    }
}

/// Declare every message in one place, so that duplicate numbers can't compile:
///
/// ```
/// use std::time::Duration;
///
/// use keel_core::prelude::*;
///
/// messages! {
///     1 PingMsg { 1 timestamp_us: Duration, 2 count: u32 }
///     2 PongMsg { 1 timestamp_us: Duration, 2 count: u32 }
/// }
/// ```
///
/// The first number is the message's `KIND`; the others are proto3 field numbers. Both are
/// part of the wire format: keep them stable. Kinds from `0xFFFF_FF00` up are keel's own. Fields can be any `schema::Field`, such as
/// `u32`, `u64`, `bool`, `f64`, `String`, or `Duration`, or your own made with `field_type!`. A
/// `Duration` is sent as a `u64` of whole microseconds, so end its name in `_us` for other tools.
#[macro_export]
macro_rules! messages {
    ($(
        $(#[$meta:meta])*
        $kind:literal $name:ident { $( $number:literal $field:ident : $ty:ty ),* $(,)? }
    )*) => {
        const _: () = $crate::schema::check_unique(&[$( $kind ),*]);

        $(
            // Field numbers start at 1, so 0 counts as taken.
            const _: () = $crate::schema::check_unique(&[0 $( , $number )*]);

            $(#[$meta])*
            #[derive(Debug, Clone, Default, PartialEq)]
            pub struct $name {
                $( #[allow(missing_docs)] pub $field: $ty, )*
            }

            impl $crate::messages::ProtoMessage for $name {
                const KIND: u32 = $kind;
                const SCHEMA: $crate::schema::Schema = $crate::schema::Schema {
                    kind: $kind,
                    name: stringify!($name),
                    fields: &[$(
                        $crate::schema::FieldDef {
                            number: $number,
                            name: stringify!($field),
                            ty: <$ty as $crate::schema::Field>::TYPE,
                            doc: "",
                            log: None,
                        },
                    )*],
                };

                fn to_bytes(&self) -> Vec<u8> {
                    let mut out = Vec::with_capacity(64);
                    $( $crate::schema::Field::to_wire(&self.$field).put($number, &mut out); )*
                    out
                }

                fn decode(data: &[u8]) -> Result<Self, $crate::error::Malformed> {
                    let mut msg = Self::default();
                    for field in $crate::proto_wire::Fields(data) {
                        match field? {
                            $(
                                ($number, wire) => {
                                    msg.$field = $crate::schema::Field::from_wire(wire)
                                        .ok_or($crate::error::Malformed)?;
                                }
                            )*
                            _ => {} // From a newer version of the message.
                        }
                    }
                    Ok(msg)
                }
            }
        )*
    };
}

pub use messages;
