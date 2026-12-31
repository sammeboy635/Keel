//! Field types, and descriptions of messages that let the console and other tools read any
//! of them. `messages!`, `telemetry!`, and `commands!` generate the descriptions.

use std::fmt;
use std::slice;
use std::time::Duration;

use super::entry::Severity;
use super::error::Malformed;
use super::proto_wire::{Fields, Wire};

/// The proto3 type of a field.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FieldType {
    /// `f64`
    Double,
    /// `u64`, or `Duration` in microseconds
    Uint64,
    /// `bool`
    Bool,
    /// `String`
    String,
    /// `Vec<u8>`
    Bytes,
    /// `u32`
    Uint32,
    /// The name of each number, from 0.
    Enum(&'static [&'static str]),
}

impl FieldType {
    /// The Rust type, for whoever types a value.
    pub fn name(self) -> &'static str {
        match self {
            Self::Double => "f64",
            Self::Uint64 => "u64",
            Self::Bool => "bool",
            Self::String => "String",
            Self::Bytes => "Vec<u8>",
            Self::Uint32 => "u32",
            Self::Enum(_) => "name",
        }
    }
}

/// A Rust type that can be a message field.
pub trait Field: Default {
    /// Its proto3 type.
    const TYPE: FieldType;

    /// The value as it's sent.
    fn to_wire(&self) -> Wire<'_>;
    /// `None` if `wire` isn't a value of this type.
    fn from_wire(wire: Wire) -> Option<Self>;
}

macro_rules! fields {
    ($( $rust:ty: $ty:expr, |$v:ident| $to:expr, $from:pat => $value:expr; )*) => {
        $(
            impl Field for $rust {
                const TYPE: FieldType = $ty;

                fn to_wire(&self) -> Wire<'_> {
                    let $v = self;
                    $to
                }

                fn from_wire(wire: Wire) -> Option<Self> {
                    match wire {
                        $from => $value,
                        _ => None,
                    }
                }
            }
        )*
    };
}

fields! {
    u32: FieldType::Uint32, |v| Wire::Varint((*v).into()), Wire::Varint(v) => v.try_into().ok();
    u64: FieldType::Uint64, |v| Wire::Varint(*v), Wire::Varint(v) => Some(v);
    bool: FieldType::Bool, |v| Wire::Varint((*v).into()), Wire::Varint(v) => Some(v != 0);
    f64: FieldType::Double, |v| Wire::Fixed64(v.to_bits()), Wire::Fixed64(v) => Some(f64::from_bits(v));
    // In whole microseconds: the rest is dropped.
    Duration: FieldType::Uint64, |v| Wire::Varint(micros(*v)), Wire::Varint(v) => Some(Duration::from_micros(v));
    String: FieldType::String, |v| Wire::Bytes(v.as_bytes()), Wire::Bytes(v) => String::from_utf8(v.into()).ok();
    Vec<u8>: FieldType::Bytes, |v| Wire::Bytes(v), Wire::Bytes(v) => Some(v.into());
    Severity: FieldType::Enum(Severity::NAMES), |v| Wire::Varint(*v as u64), Wire::Varint(v) => Severity::from_number(v);
}

/// Stops at the largest number there is.
fn micros(time: Duration) -> u64 {
    time.as_micros().try_into().unwrap_or(u64::MAX)
}

/// Wraps a field type in one of your own, to give it methods or keep units apart:
///
/// ```
/// use keel_core::prelude::*;
///
/// field_type! {
///     /// A length.
///     #[derive(Copy, PartialOrd)]
///     pub struct Meters(f64);
/// }
///
/// impl Meters {
///     pub fn as_feet(self) -> f64 {
///         self.0 / 0.3048
///     }
/// }
///
/// messages! {
///     1 Altitude { 1 height: Meters }
/// }
/// ```
///
/// It's sent and described exactly as the type inside, so switching a field to it or back
/// changes nothing for receivers or recordings. Consoles and other tools that read any message
/// show the plain value.
///
/// It gets `Debug`, `Clone`, `Default`, and `PartialEq`; derive others as above. Implement
/// `Display` to use it in the log text of `telemetry!`.
#[macro_export]
macro_rules! field_type {
    ($( $(#[$meta:meta])* $vis:vis struct $name:ident($inner:ty); )*) => {
        $(
            $(#[$meta])*
            #[derive(Debug, Clone, Default, PartialEq)]
            $vis struct $name(#[allow(missing_docs)] pub $inner);

            impl $crate::schema::Field for $name {
                const TYPE: $crate::schema::FieldType = <$inner as $crate::schema::Field>::TYPE;

                fn to_wire(&self) -> $crate::proto_wire::Wire<'_> {
                    $crate::schema::Field::to_wire(&self.0)
                }

                fn from_wire(wire: $crate::proto_wire::Wire) -> Option<Self> {
                    <$inner as $crate::schema::Field>::from_wire(wire).map(Self)
                }
            }
        )*
    };
}

pub use field_type;

/// A field's value, whatever its type.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// A whole number, or the number of an enum value.
    Uint(u64),
    /// A number with a fraction.
    Float(f64),
    /// On or off.
    Bool(bool),
    /// Text, or bytes as hex.
    Text(String),
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Uint(v) => v.fmt(f),
            Self::Float(v) => v.fmt(f),
            Self::Bool(v) => v.fmt(f),
            Self::Text(v) => v.fmt(f),
        }
    }
}

impl From<u32> for Value {
    fn from(v: u32) -> Self {
        Self::Uint(v.into())
    }
}

impl From<String> for Value {
    fn from(v: String) -> Self {
        Self::Text(v)
    }
}

impl From<Severity> for Value {
    fn from(v: Severity) -> Self {
        Self::Text(v.name().to_string())
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

/// Describes one field of a message.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FieldDef {
    /// Its proto3 field number.
    pub number: u32,
    /// Name as declared.
    pub name: &'static str,
    /// Its proto3 type.
    pub ty: FieldType,
    /// Telemetry only: what it means.
    pub doc: &'static str,
    /// Telemetry only: the severity of the line a change writes to the log, if it writes one.
    pub log: Option<Severity>,
    /// Commands only: what it is if it's left out, as written in the code. Empty if it's required.
    pub default: &'static str,
}

impl FieldDef {
    /// A field of type `T`.
    pub const fn new<T: Field>(number: u32, name: &'static str) -> Self {
        Self { number, name, ty: T::TYPE, doc: "", log: None, default: "" }
    }

    /// The value in `wire`, or the default if the field wasn't sent.
    fn value(&self, wire: Option<Wire>) -> Result<Value, Malformed> {
        fn read<T: Field>(wire: Option<Wire>) -> Result<T, Malformed> {
            wire.map_or(Ok(T::default()), |w| T::from_wire(w).ok_or(Malformed))
        }
        Ok(match self.ty {
            FieldType::Double => Value::Float(read(wire)?),
            FieldType::Bool => Value::Bool(read(wire)?),
            FieldType::String => Value::Text(read(wire)?),
            FieldType::Bytes => Value::Text(hex(&read::<Vec<u8>>(wire)?)),
            FieldType::Uint32 | FieldType::Uint64 | FieldType::Enum(_) => Value::Uint(read(wire)?),
        })
    }
}

/// What kind of message something is: its number, name, and fields.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Schema {
    /// Its `KIND`. 0 if it isn't sent on the bus.
    pub kind: u32,
    /// The message's name, without a package.
    pub name: &'static str,
    /// Its fields, in the order declared.
    pub fields: &'static [FieldDef],
}

impl Schema {
    /// Encodes `values`, one for every field, in order.
    pub fn encode(&self, values: &[Wire]) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        for (field, value) in self.fields.iter().zip(values) {
            value.put(field.number, &mut out);
        }
        out
    }

    /// Reads what `encode` made, one field at a time.
    pub fn read<'a>(&self, payload: &'a [u8]) -> Result<Read<'a>, Malformed> {
        let mut sent = Vec::with_capacity(self.fields.len());
        for field in Fields(payload) {
            sent.push(field?);
        }
        Ok(Read { fields: self.fields.iter(), sent })
    }

    /// The value of every field, in order.
    pub fn decode(&self, payload: &[u8]) -> Result<Vec<Value>, Malformed> {
        let mut read = self.read(payload)?;
        self.fields.iter().map(|field| field.value(read.next_wire())).collect()
    }

    /// `name=value` for every field.
    pub fn format(&self, payload: &[u8]) -> String {
        let Ok(values) = self.decode(payload) else {
            return "(malformed)".to_string();
        };
        let fields = self.fields.iter().zip(values);
        let texts: Vec<_> = fields.map(|(f, v)| format!("{}={v}", f.name)).collect();
        texts.join("  ")
    }

    /// The encoded `google.protobuf.FileDescriptorSet` for this message, as `protoc` would
    /// make it. The field numbers are from `google/protobuf/descriptor.proto`.
    pub fn descriptor_set(&self, package: &str) -> Vec<u8> {
        let mut message = Vec::new();
        text(self.name).put(1, &mut message);
        for field in self.fields {
            let enum_name = format!("{}_enum", field.name);
            let mut type_name = String::new();
            let ty = match field.ty {
                FieldType::Double => 1,
                FieldType::Uint64 => 4,
                FieldType::Bool => 8,
                FieldType::String => 9,
                FieldType::Bytes => 12,
                FieldType::Uint32 => 13,
                FieldType::Enum(names) => {
                    // Declared inside the message.
                    type_name = format!(".{package}.{}.{enum_name}", self.name);
                    let mut def = encode(&[(1, text(&enum_name))]);
                    for (number, name) in (0..).zip(names) {
                        let value = encode(&[(1, text(name)), (2, Wire::Varint(number))]);
                        Wire::Bytes(&value).put(2, &mut def);
                    }
                    Wire::Bytes(&def).put(4, &mut message);
                    14
                }
            };
            let def = encode(&[
                (1, text(field.name)),
                (3, Wire::Varint(field.number.into())),
                (4, Wire::Varint(1)), // LABEL_OPTIONAL
                (5, Wire::Varint(ty)),
                (6, text(&type_name)),
            ]);
            Wire::Bytes(&def).put(2, &mut message);
        }
        let file = encode(&[
            (1, text(&format!("{package}/{}.proto", self.name))),
            (2, text(package)),
            (4, Wire::Bytes(&message)),
            (12, text("proto3")),
        ]);
        encode(&[(1, Wire::Bytes(&file))])
    }
}

/// The values in an encoded message, in the order of its fields. Fields that the schema doesn't have are
/// skipped: they're from a newer version.
pub struct Read<'a> {
    fields: slice::Iter<'static, FieldDef>,
    sent: Vec<(u32, Wire<'a>)>,
}

impl<'a> Read<'a> {
    /// The next field's value. If it wasn't sent, that's the default.
    #[allow(clippy::should_implement_trait)]
    pub fn next<T: Field>(&mut self) -> Result<T, Malformed> {
        self.next_wire().map_or(Ok(T::default()), |wire| T::from_wire(wire).ok_or(Malformed))
    }

    fn next_wire(&mut self) -> Option<Wire<'a>> {
        let number = self.fields.next()?.number;
        // The last one counts if it was sent twice.
        self.sent.iter().rev().find(|(sent, _)| *sent == number).map(|(_, wire)| *wire)
    }
}

fn text(value: &str) -> Wire<'_> {
    Wire::Bytes(value.as_bytes())
}

fn encode(fields: &[(u32, Wire)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (number, value) in fields {
        value.put(*number, &mut out);
    }
    out
}

/// Space-separated hex, for wire dumps.
pub fn hex(bytes: &[u8]) -> String {
    let bytes: Vec<_> = bytes.iter().map(|b| format!("{b:02x}")).collect();
    bytes.join(" ")
}

/// Numbers fields from 1 in order. Used by `telemetry!`.
pub const fn number<const N: usize>(mut fields: [FieldDef; N]) -> [FieldDef; N] {
    let mut i = 0;
    while i < N {
        fields[i].number = i as u32 + 1;
        i += 1;
    }
    fields
}

/// Fails to compile if a number is used twice. Used by the declaration macros.
pub const fn check_unique(numbers: &[u32]) {
    let mut i = 0;
    while i < numbers.len() {
        let mut j = i + 1;
        while j < numbers.len() {
            assert!(numbers[i] != numbers[j], "duplicate number");
            j += 1;
        }
        i += 1;
    }
}
