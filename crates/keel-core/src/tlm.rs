//! Declarative telemetry: the current state of every instance, always readable.
//!
//! `tlm!` changes a component's telemetry and, if anything is different, sends the whole
//! table as one message.
//! The console keeps the latest from each instance.

use std::ops::Deref;

use super::log::Emitter;
use super::messages::{Packed, To};
use super::schema::Schema;

/// A component's telemetry. Implemented by `telemetry!`.
pub trait TlmTable: Default + Clone + Send + 'static {
    /// Its name and fields.
    const SCHEMA: Schema;

    /// Encodes the whole table as proto3.
    fn to_bytes(&self) -> Vec<u8>;
    /// Logs the text of each field that has one and is different from `old`.
    fn log_changes(&self, old: &Self, log: &Emitter);
}

impl TlmTable for () {
    const SCHEMA: Schema = Schema {
        kind: 0,
        name: "",
        fields: &[],
    };

    fn to_bytes(&self) -> Vec<u8> {
        Vec::new()
    }

    fn log_changes(&self, _: &Self, _: &Emitter) {}
}

/// A component's telemetry, `ctx.tlm`.
///
/// Read fields directly (`ctx.tlm.sent`); change them with `update`, which also sends them
/// if they're different.
pub struct Tlm<T> {
    table: T,
    /// The table as it was last sent.
    sent: Vec<u8>,
    log: Emitter,
}

impl<T: TlmTable> Tlm<T> {
    /// Starts from defaults and sends them.
    pub fn new(log: Emitter) -> Self {
        let table = T::default();
        let sent = table.to_bytes();
        let tlm = Self { table, sent, log };
        tlm.send();
        tlm
    }

    /// Changes any number of fields together. Each changed field that has log text writes
    /// one line, showing the values after the change. If nothing is different, nothing is sent,
    /// so there's no need to check first.
    pub fn update(&mut self, change: impl FnOnce(&mut T)) {
        let old = self.table.clone();
        change(&mut self.table);
        self.table.log_changes(&old, &self.log);
        let bytes = self.table.to_bytes();
        if bytes != self.sent {
            self.sent = bytes;
            self.send();
        }
    }

    fn send(&self) {
        if !T::SCHEMA.fields.is_empty() {
            let contents = Packed { schema: T::SCHEMA, payload: self.sent.clone() };
            self.log.send(self.log.now(), To::Tlm, contents);
        }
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
/// telemetry field, use `ctx.tlm.update`.
#[macro_export]
macro_rules! tlm {
    ($ctx:expr, $( $field:ident $op:tt $value:expr ),+ $(,)?) => {
        $ctx.tlm.update(|t| { $( t.$field $op $value; )+ })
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

        impl $crate::tlm::TlmTable for $name {
            const SCHEMA: $crate::schema::Schema = $crate::schema::Schema {
                kind: 0,
                name: stringify!($name),
                fields: &$crate::schema::number([$(
                    $crate::schema::FieldDef {
                        number: 0,
                        name: stringify!($field),
                        ty: <$ty as $crate::schema::Field>::TYPE,
                        doc: $doc,
                        log: $crate::telemetry!(@log $( $sev )?),
                    },
                )*]),
            };

            fn to_bytes(&self) -> Vec<u8> {
                let mut out = Vec::with_capacity(64);
                let mut number = 0;
                $(
                    number += 1;
                    $crate::schema::Field::to_wire(&self.$field).put(number, &mut out);
                )*
                out
            }

            #[allow(unused_variables)]
            fn log_changes(&self, old: &Self, log: &$crate::log::Emitter) {
                let Self { $( $field ),* } = self;
                $( $(
                    if *$field != old.$field {
                        let severity = $crate::entry::Severity::$sev;
                        log.line(stringify!($field), severity, format!($text));
                    }
                )? )*
            }
        }
    };
}

pub use telemetry;
