//! Declarative telemetry: the current state of every instance, always readable.
//!
//! `tlm!` changes a component's telemetry and, if anything is different, sends the whole
//! table as one message.
//! The console keeps the latest from each instance.

use std::ops::Deref;

use super::entry::LogPacket;
use super::messages::{Contents, Packed};
use super::schema::{Group, Schema};

/// A component's telemetry: a message with all of its values. Implemented by `telemetry!`.
pub trait TlmTable: Contents + Default + Clone + Send {
    /// A log line for each field that has text and is different from `old`.
    fn log_changes(&self, old: &Self) -> Vec<LogPacket>;
}

const NO_TLM: Schema = Schema { group: Group::Telemetry, kind: 0, name: "", fields: &[] };

/// For components without telemetry.
impl Contents for () {
    const SCHEMA: Option<Schema> = Some(NO_TLM);

    fn pack(&self) -> Packed {
        Packed { schema: NO_TLM, payload: Vec::new() }
    }

    fn unpack(_: &Packed) -> Option<Self> {
        None
    }
}

impl TlmTable for () {
    fn log_changes(&self, _: &Self) -> Vec<LogPacket> {
        Vec::new()
    }
}

/// A component's telemetry, `ctx.tlm`.
///
/// Read fields directly (`ctx.tlm.sent`). Change them with `tlm!` or `ctx.update_tlm`, which also send them
/// if they're different.
pub struct Tlm<T> {
    table: T,
    /// The table as it was last sent. `None` before the first time.
    sent: Option<Packed>,
}

/// What to send after an update.
pub(super) struct Changes {
    pub lines: Vec<LogPacket>,
    /// The whole table, if anything in it is different.
    pub table: Option<Packed>,
}

impl<T: TlmTable> Tlm<T> {
    /// Starts from defaults, which the first update sends.
    pub(super) fn new() -> Self {
        Self { table: T::default(), sent: None }
    }

    /// Changes any number of fields together, and gives what's to be sent because of it.
    pub(super) fn update(&mut self, change: impl FnOnce(&mut T)) -> Changes {
        let old = self.table.clone();
        change(&mut self.table);
        let lines = self.table.log_changes(&old);

        let new = self.table.pack();
        let is_sent = self.sent.as_ref().is_some_and(|sent| sent.payload == new.payload);
        if is_sent || new.schema.fields.is_empty() {
            return Changes { lines, table: None };
        }
        self.sent = Some(new.clone());
        Changes { lines, table: Some(new) }
    }
}

impl<T> Deref for Tlm<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.table
    }
}

/// Changes one or more telemetry fields together, and sends them if any is different:
/// `tlm!(ctx, sent += 1, last_ping = count)`.
///
/// `ctx` is the `Context`. For anything else, such as an `if` or a value that needs another
/// telemetry field, use `ctx.update_tlm`.
#[macro_export]
macro_rules! tlm {
    ($ctx:expr, $( $field:ident $op:tt $value:expr ),+ $(,)?) => {
        $ctx.update_tlm(|t| { $( t.$field $op $value; )+ })
    };
}

pub use tlm;

/// Declare a component's telemetry in one place, one line per value:
///
/// ```
/// use keel_core::prelude::*;
///
/// telemetry! {
///     pub struct PingerTlm {
///         running: bool, HI "Running: {running}" => "Automatic pinging is on",
///         received: u32, LO "Received pong: {last_pong}" => "Pongs received",
///         last_pong: u32 => "Count in the latest pong",
///     }
/// }
/// ```
///
/// The optional severity and text write a log line whenever that value changes. The text can
/// use any field in the table. Setting a value to what it already was writes nothing, so to
/// log every occurrence, put the text on a counter.
///
/// Values can be any `schema::Field`, such as `bool`, `u32`, `u64`, or `f64`, and start at
/// their type's default. Field names are part of the ground interface, as
/// `<instance>.<field>`: keep them stable. They become a proto3 message with fields numbered
/// from 1 in order, so add new ones at the end.
///
/// Another component gets all of it at once, each time any of it changes, by listing
/// `Pinger(Msg<PingerTlm>) from all`.
#[macro_export]
macro_rules! telemetry {
    (@log) => { None };
    (@log $sev:ident) => { Some($crate::entry::Severity::$sev) };
    ($vis:vis struct $name:ident {
        $( $field:ident : $ty:ty $( , $sev:ident $text:literal )? => $doc:literal ),* $(,)?
    }) => {
        #[derive(Debug, Clone, Default)]
        $vis struct $name {
            $( #[doc = $doc] pub $field: $ty, )*
        }

        impl $name {
            /// Its name and fields.
            pub const SCHEMA: $crate::schema::Schema = $crate::schema::Schema {
                group: $crate::schema::Group::Telemetry,
                kind: 0,
                name: stringify!($name),
                fields: &$crate::schema::number([$(
                    $crate::schema::FieldDef {
                        doc: $doc,
                        log: $crate::telemetry!(@log $( $sev )?),
                        ..$crate::schema::FieldDef::new::<$ty>(0, stringify!($field))
                    },
                )*]),
            };
        }

        $crate::contents!($name { $( $field ),* });

        impl $crate::tlm::TlmTable for $name {
            #[allow(unused_mut, unused_variables)]
            fn log_changes(&self, old: &Self) -> Vec<$crate::entry::LogPacket> {
                let mut lines = Vec::new();
                let Self { $( $field ),* } = self;
                $( $(
                    if *$field != old.$field {
                        let severity = $crate::entry::Severity::$sev;
                        lines.push($crate::entry::LogPacket { severity, message: format!($text) });
                    }
                )? )*
                lines
            }
        }
    };
}

pub use telemetry;
