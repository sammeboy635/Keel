//! Declarative proto3 messages, and `Msg`, which carries one from its sender.

use std::ops::Deref;
use std::time::Duration;

use super::bus::NodeId;
use super::commands::CommandMeta;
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

/// What a message can hold: a type declared with `messages!`, `telemetry!` or `commands!`, or `Packed`,
/// which can be any of them.
#[diagnostic::on_unimplemented(
    message = "`{Self}` isn't something that a message can hold",
    note = "declare it with `messages!`, `telemetry!` or `commands!`, or use `Msg` for any of them"
)]
pub trait Contents: Sized + 'static {
    /// Its number. `None` for `Packed`.
    const KIND: Option<u32>;
    /// If it's a component's commands, every one, in the order declared.
    const COMMANDS: &'static [CommandMeta] = &[];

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

/// What an event can hold: a message's contents alone, or the whole `Msg`.
#[diagnostic::on_unimplemented(
    message = "`{Self}` isn't something that an event can receive",
    note = "write `PingMsg` for its contents, `Msg<PingMsg>` to also see who sent it, or `Msg` for any type"
)]
pub trait Received: 'static {
    /// The type of the contents.
    type Contents: Contents;

    /// Takes what it needs from the message.
    fn receive(message: Msg<Self::Contents>) -> Self;
}

impl<T: Contents> Received for T {
    type Contents = T;

    fn receive(message: Msg<T>) -> Self {
        message.contents
    }
}

impl<T: Contents> Received for Msg<T> {
    type Contents = T;

    fn receive(message: Msg<T>) -> Self {
        message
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
            To::Log => format!("/{}/log", self.source),
            To::Tlm => format!("/{}/tlm", self.source),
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
/// part of the wire format: keep them stable. Kinds from `0xFFFF_FE00` up are keel's own. Fields can be any `schema::Field`, such as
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
            }

            $crate::contents!($name { $( $field ),* });
        )*
    };
}

pub use messages;

/// Packs and unpacks what `messages!` and `telemetry!` declare. The type's `SCHEMA` lists the same fields,
/// in the same order.
#[doc(hidden)]
#[macro_export]
macro_rules! contents {
    ($name:ident { $( $field:ident ),* }) => {
        #[allow(dead_code)]
        impl $name {
            /// Encodes it as proto3.
            pub fn to_bytes(&self) -> Vec<u8> {
                Self::SCHEMA.encode(&[$( $crate::schema::Field::to_wire(&self.$field) ),*])
            }

            /// Decodes proto3 bytes. Fields it doesn't know are skipped: they're from a newer version.
            #[allow(unused_mut, unused_variables)]
            pub fn decode(data: &[u8]) -> Result<Self, $crate::error::Malformed> {
                let mut read = Self::SCHEMA.read(data)?;
                Ok(Self { $( $field: read.next()? ),* })
            }
        }

        impl $crate::messages::Contents for $name {
            const KIND: ::std::option::Option<u32> = Some(Self::SCHEMA.kind);

            fn pack(&self) -> $crate::messages::Packed {
                $crate::messages::Packed { schema: Self::SCHEMA, payload: self.to_bytes() }
            }

            fn unpack(packed: &$crate::messages::Packed) -> ::std::option::Option<Self> {
                (packed.schema == Self::SCHEMA).then(|| Self::decode(&packed.payload).ok())?
            }
        }
    };
}
