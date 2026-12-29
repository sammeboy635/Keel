//! Declarative proto3 messages, and `Message`, which carries one from its sender.

use super::bus::NodeId;
use super::clock::Micros;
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
    /// When it was sent, on the system's clock.
    pub at_us: Micros,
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
/// use keel_core::prelude::*;
///
/// messages! {
///     1 PingMsg { 1 timestamp_us: Micros, 2 count: u32 }
///     2 PongMsg { 1 timestamp_us: Micros, 2 count: u32 }
/// }
/// ```
///
/// The first number is the message's `KIND`; the others are proto3 field numbers. Both are
/// part of the wire format: keep them stable. Kinds from `0xFFFF_FF00` up are keel's own. Fields can be any `schema::Field`, such as
/// `u32`, `u64`, `bool`, `f64`, or `String`, or your own made with `field_type!`.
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

#[cfg(test)]
mod tests {
    use super::*;

    crate::messages! {
        1 Sample { 1 on: bool, 2 n: u32, 3 big: u64, 15 x: f64, 16 text: String }
        2 Partial { 2 n: u32 }
    }

    #[test]
    fn every_field_type_roundtrips() {
        let widest = Sample {
            on: true,
            n: u32::MAX,
            big: u64::MAX,
            x: -1.5,
            text: "é".into(),
        };
        let wire = widest.to_bytes();
        assert_eq!(Sample::decode(&wire), Ok(widest));
        assert!(Sample::default().to_bytes().is_empty());
        // Unknown fields are skipped, and a cut-off message is an error.
        assert_eq!(Partial::decode(&wire), Ok(Partial { n: u32::MAX }));
        assert!(Sample::decode(&wire[..wire.len() - 1]).is_err());
        // So is a value that doesn't fit its field: a wrong type, or 2^64.
        assert!(Partial::decode(&[0x12, 0]).is_err());
        assert!(Sample::decode(&[0x18, 255, 255, 255, 255, 255, 255, 255, 255, 255, 2]).is_err());
    }
}
