//! Declarative proto3 messages, and `Msg`, which carries one from its sender.

use std::ops::Deref;
use std::time::Duration;

use super::router::{is_tlm, NodeId};
use super::commands::CommandMeta;
use super::entry::LogPacket;
use super::schema::Schema;

/// Anything a component sent: a message to another one, a log line, telemetry, or a param change.
///
/// It travels packed, so that anyone can pass it on or record it without knowing its type: a plain
/// `Msg` can hold anything. A `Msg<PingMsg>` has been opened. Read the fields of what's inside
/// directly: `ping.count`. If one has the same name as a field here, it's `ping.contents.at`.
#[derive(Debug, Clone, PartialEq)]
pub struct Msg<T = Packed> {
    /// When it was sent: the time since the system's clock read zero. With an `origin`, it's the other
    /// program's clock.
    pub at: Duration,
    /// Who sent it, for replying. `ALL_NODES` if that's keel itself, or `main`. `ctx.name` gives its name.
    pub src: NodeId,
    /// For a log line or telemetry from another program, whose it is there. Then `src` is the link that it
    /// came through.
    pub origin: Option<NodeId>,
    /// The node it's for. `ALL_NODES` is everyone, as for the log and telemetry.
    pub dst: NodeId,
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
    /// Its number, name, and fields. `None` for `Packed`, which can be any type, and for a component's
    /// commands, which have one each.
    const SCHEMA: Option<Schema>;
    /// If it's a component's commands, every one, in the order declared.
    const COMMANDS: &'static [CommandMeta] = &[];

    /// Gets it ready to travel.
    fn pack(&self) -> Packed;
    /// `None` if it's another kind of message or malformed.
    fn unpack(packed: &Packed) -> Option<Self>;
}

impl Contents for Packed {
    const SCHEMA: Option<Schema> = None;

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
        let contents = self.decode()?;
        Some(Msg { at: self.at, src: self.src, origin: self.origin, dst: self.dst, contents })
    }

    /// Whether it's a line of the log.
    pub fn is_log(&self) -> bool {
        self.schema == LogPacket::SCHEMA
    }

    /// Whether it's telemetry: all that its sender has, which replaces what it sent before.
    pub fn is_tlm(&self) -> bool {
        is_tlm(Some(self.schema))
    }

    /// A name for this stream of messages, such as `/nav_pinger/PingMsg`, if `sender` is who sent it.
    pub fn topic(&self, sender: &str) -> String {
        let kind = match self.schema.name {
            _ if self.is_log() => "log",
            _ if self.is_tlm() => "tlm",
            name => name,
        };
        format!("/{sender}/{kind}")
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
/// The first number is the message's own; the others are proto3 field numbers, from 1. Both are part of the
/// wire format: keep them stable. Fields can be any `schema::Field`, such as `u32`, `u64`, `bool`, `f64`,
/// `String`, or `Duration`. A `Duration` is sent as a `u64` of whole microseconds, so end its name in `_us`
/// for other tools.
///
/// keel's own start with `keel:`, which gives them numbers apart from yours.
#[macro_export]
macro_rules! messages {
    (keel: $( $(#[$meta:meta])* $kind:literal $name:ident { $( $fields:tt )* } )*) => {
        $crate::messages! { @in Keel $( $(#[$meta])* $kind $name { $( $fields )* } )* }
    };
    ($( $(#[$meta:meta])* $kind:literal $name:ident { $( $fields:tt )* } )*) => {
        $crate::messages! { @in Message $( $(#[$meta])* $kind $name { $( $fields )* } )* }
    };
    (@in $group:ident $(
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
                /// Its group, number, name, and fields.
                pub const SCHEMA: $crate::schema::Schema = $crate::schema::Schema {
                    group: $crate::schema::Group::$group,
                    kind: $kind,
                    name: stringify!($name),
                    fields: &[$(
                        $crate::schema::FieldDef::new::<$ty>($number, stringify!($field)),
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
            const SCHEMA: ::std::option::Option<$crate::schema::Schema> = Some(Self::SCHEMA);

            fn pack(&self) -> $crate::messages::Packed {
                $crate::messages::Packed { schema: Self::SCHEMA, payload: self.to_bytes() }
            }

            fn unpack(packed: &$crate::messages::Packed) -> ::std::option::Option<Self> {
                (packed.schema == Self::SCHEMA).then(|| Self::decode(&packed.payload).ok())?
            }
        }
    };
}
