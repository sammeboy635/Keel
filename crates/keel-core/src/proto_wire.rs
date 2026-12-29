//! The proto3 wire format: a message is a series of numbered values.

use super::error::Malformed;

/// One field's value in the form it's sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wire<'a> {
    /// `uint32`, `uint64`, `bool`, and enums.
    Varint(u64),
    /// `double`, as its bits.
    Fixed64(u64),
    /// `string`, `bytes`, and messages.
    Bytes(&'a [u8]),
    /// `float` and `fixed32`. No `Field` uses it, but newer messages may.
    Fixed32(u32),
}

impl Wire<'_> {
    /// Appends this value as field `number`. As proto3 requires, defaults aren't sent.
    pub fn put(self, number: u32, out: &mut Vec<u8>) {
        let tag = u64::from(number) << 3;
        match self {
            Self::Varint(0) | Self::Fixed64(0) | Self::Bytes([]) | Self::Fixed32(0) => {}
            Self::Varint(value) => {
                put_varint(tag, out);
                put_varint(value, out);
            }
            Self::Fixed64(value) => {
                put_varint(tag | 1, out);
                out.extend(value.to_le_bytes());
            }
            Self::Bytes(value) => {
                put_varint(tag | 2, out);
                put_varint(value.len() as u64, out);
                out.extend(value);
            }
            Self::Fixed32(value) => {
                put_varint(tag | 5, out);
                out.extend(value.to_le_bytes());
            }
        }
    }
}

fn put_varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push(value as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// Reads an encoded message as `(number, value)` pairs. Stop at the first error.
pub struct Fields<'a>(pub &'a [u8]);

impl<'a> Iterator for Fields<'a> {
    type Item = Result<(u32, Wire<'a>), Malformed>;

    fn next(&mut self) -> Option<Self::Item> {
        (!self.0.is_empty()).then(|| self.field().ok_or(Malformed))
    }
}

impl<'a> Fields<'a> {
    fn field(&mut self) -> Option<(u32, Wire<'a>)> {
        let tag = self.varint()?;
        let number = u32::try_from(tag >> 3).ok().filter(|n| *n != 0)?;
        let value = match tag & 7 {
            0 => Wire::Varint(self.varint()?),
            1 => Wire::Fixed64(u64::from_le_bytes(self.take(8)?.try_into().ok()?)),
            2 => {
                let len = usize::try_from(self.varint()?).ok()?;
                Wire::Bytes(self.take(len)?)
            }
            5 => Wire::Fixed32(u32::from_le_bytes(self.take(4)?.try_into().ok()?)),
            _ => return None,
        };
        Some((number, value))
    }

    fn varint(&mut self) -> Option<u64> {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let byte = self.take(1)?[0];
            // Only one bit is left for the tenth byte.
            if shift == 63 && byte > 1 {
                return None;
            }
            value |= u64::from(byte & 0x7F) << shift;
            if byte < 0x80 {
                return Some(value);
            }
        }
        None
    }

    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(len)?;
        self.0 = rest;
        Some(taken)
    }
}
