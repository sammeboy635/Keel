//! Declarative proto3 messages, and `Msg`, which carries one from its sender.

use std::ops::Deref;
use std::time::Duration;

use super::bus::NodeId;
use super::schema::Schema;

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
/// It travels packed, so that anyone can pass it on or record it without knowing its type: a plain
/// `Msg` can hold anything. A `Msg<PingMsg>` has been opened. Read the fields of what's inside
/// directly: `ping.count`. If one has the same name as a field here, it's `ping.contents.at`.
#[derive(Debug, Clone, PartialEq)]
pub struct Msg<T = Packed> {
    /// When it was sent: the time since the system's clock read zero.
    pub at: Duration,
    /// The name of the instance that sent it.
    pub source: &'static str,
    /// That instance's node ID, for replying. `ALL_NODES` if keel itself sent it.
    pub src: NodeId,
    /// Where it was going.
    pub to: To,
    /// What was sent.
    pub contents: T,
}

/// The contents of a message as they travel: bytes, and how to read them.
#[derive(Debug, Clone, PartialEq)]
pub struct Packed {
    /// What kind of message it is, and how to read `payload`.
    pub schema: Schema,
    /// The message, encoded as proto3.
    pub payload: Vec<u8>,
}

/// What a message can hold: any type declared with `messages!`, or `Packed`, which can be any of them.
#[diagnostic::on_unimplemented(
    message = "`{Self}` wasn't declared with `messages!`",
    note = "write `Msg<PingMsg>` for one type, or `Msg` for any"
)]
pub trait Contents: Sized + 'static {
    /// Its number. `None` for `Packed`.
    const KIND: Option<u32>;

    /// Gets it ready to travel.
    fn pack(&self) -> Packed;
    /// `None` if it's another kind of message or malformed.
    fn unpack(packed: &Packed) -> Option<Self>;
}

impl Contents for Packed {
    const KIND: Option<u32> = None;

    fn pack(&self) -> Packed {
        self.clone()
    }

    fn unpack(packed: &Packed) -> Option<Self> {
        Some(packed.clone())
    }
}

impl<T> Deref for Msg<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.contents
    }
}

impl Msg {
    /// The contents as an `M`, or `None` if it's another kind of message or malformed.
    pub fn decode<M: Contents>(&self) -> Option<M> {
        M::unpack(&self.contents)
    }

    /// The same message with its contents as an `M`, or `None` like `decode`.
    pub fn open<M: Contents>(&self) -> Option<Msg<M>> {
        let Self { at, source, src, to, .. } = *self;
        Some(Msg { at, source, src, to, contents: self.decode()? })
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

            #[allow(dead_code)]
            impl $name {
                /// Its number on the wire. 0 if it isn't sent on the bus.
                pub const KIND: u32 = $kind;
                /// Its name and fields.
                pub const SCHEMA: $crate::schema::Schema = $crate::schema::Schema {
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

                /// Encodes it as proto3.
                pub fn to_bytes(&self) -> Vec<u8> {
                    let mut out = Vec::with_capacity(64);
                    $( $crate::schema::Field::to_wire(&self.$field).put($number, &mut out); )*
                    out
                }

                /// Decodes proto3 bytes. Fields it doesn't know are skipped.
                pub fn decode(data: &[u8]) -> Result<Self, $crate::error::Malformed> {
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

            impl $crate::messages::Contents for $name {
                const KIND: ::std::option::Option<u32> = Some(Self::KIND);

                fn pack(&self) -> $crate::messages::Packed {
                    $crate::messages::Packed { schema: Self::SCHEMA, payload: self.to_bytes() }
                }

                fn unpack(packed: &$crate::messages::Packed) -> ::std::option::Option<Self> {
                    (packed.schema == Self::SCHEMA).then(|| Self::decode(&packed.payload).ok())?
                }
            }
        )*
    };
}

pub use messages;
