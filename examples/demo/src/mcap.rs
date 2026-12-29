//! Writes MCAP files (<https://mcap.dev/spec>), which Foxglove and the `mcap` tools can open.
//!
//! This is the simplest valid form: records in the order they're written, without chunks,
//! compression, or an index. Messages are protobuf.

use std::collections::HashMap;
use std::io::{self, Write};

const MAGIC: &[u8] = b"\x89MCAP0\r\n";

const HEADER: u8 = 0x01;
const FOOTER: u8 = 0x02;
const SCHEMA: u8 = 0x03;
const CHANNEL: u8 = 0x04;
const MESSAGE: u8 = 0x05;
const DATA_END: u8 = 0x0F;

struct Channel {
    id: u16,
    sequence: u32,
}

pub struct McapWriter<W: Write> {
    out: W,
    /// Bytes written so far.
    bytes: u64,
    /// By topic.
    channels: HashMap<String, Channel>,
}

impl<W: Write> McapWriter<W> {
    pub fn new(out: W) -> io::Result<Self> {
        let mut mcap = Self {
            out,
            bytes: MAGIC.len() as u64,
            channels: HashMap::new(),
        };
        mcap.out.write_all(MAGIC)?;
        let mut header = Vec::new();
        put_str(&mut header, ""); // No particular profile.
        put_str(&mut header, "keel");
        mcap.record(HEADER, &[&header])?;
        Ok(mcap)
    }

    /// Writes one protobuf message. `schema` is its full name, such as `keel_demo.ImuSample`,
    /// and `descriptor_set` describes it; that is only called for a topic's first message.
    pub fn write(
        &mut self,
        topic: &str,
        schema: &str,
        descriptor_set: impl FnOnce() -> Vec<u8>,
        time_ns: u64,
        payload: &[u8],
    ) -> io::Result<()> {
        if !self.channels.contains_key(topic) {
            self.add_channel(topic, schema, descriptor_set)?;
        }
        let channel = self.channels.get_mut(topic).expect("just added");
        let mut head = Vec::with_capacity(22);
        head.extend(channel.id.to_le_bytes());
        head.extend(channel.sequence.to_le_bytes());
        head.extend(time_ns.to_le_bytes()); // When it was logged,
        head.extend(time_ns.to_le_bytes()); // and when it was sent.
        channel.sequence = channel.sequence.wrapping_add(1);
        self.record(MESSAGE, &[&head, payload])
    }

    fn add_channel(
        &mut self,
        topic: &str,
        schema: &str,
        descriptor_set: impl FnOnce() -> Vec<u8>,
    ) -> io::Result<()> {
        // Every channel gets its own schema, with the same ID. They count from 1, because
        // schema 0 means "none".
        let id = u16::try_from(self.channels.len() + 1)
            .map_err(|_| io::Error::other("too many MCAP channels"))?;
        let mut body = id.to_le_bytes().to_vec();
        put_str(&mut body, schema);
        put_str(&mut body, "protobuf");
        put_bytes(&mut body, &descriptor_set());
        self.record(SCHEMA, &[&body])?;

        let mut body = id.to_le_bytes().to_vec();
        body.extend(id.to_le_bytes());
        put_str(&mut body, topic);
        put_str(&mut body, "protobuf");
        put_bytes(&mut body, &[]); // No metadata.
        self.record(CHANNEL, &[&body])?;
        self.channels.insert(topic.to_string(), Channel { id, sequence: 0 });
        Ok(())
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }

    /// Completes the file. Without this, readers report it as cut off, but the messages in
    /// it can still be recovered.
    pub fn finish(mut self) -> io::Result<()> {
        self.record(DATA_END, &[&[0; 4]])?; // No checksum.
        self.record(FOOTER, &[&[0; 20]])?; // No summary section and no checksum.
        self.out.write_all(MAGIC)?;
        self.out.flush()
    }

    /// Every record is a type, a length, and that many bytes.
    fn record(&mut self, op: u8, parts: &[&[u8]]) -> io::Result<()> {
        let len: u64 = parts.iter().map(|p| p.len() as u64).sum();
        self.out.write_all(&[op])?;
        self.out.write_all(&len.to_le_bytes())?;
        for part in parts {
            self.out.write_all(part)?;
        }
        self.bytes += 9 + len;
        Ok(())
    }
}

fn put_str(out: &mut Vec<u8>, value: &str) {
    put_bytes(out, value.as_bytes());
}

fn put_bytes(out: &mut Vec<u8>, value: &[u8]) {
    out.extend((value.len() as u32).to_le_bytes());
    out.extend(value);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_matches_the_spec() {
        let mut file = Vec::new();
        let mut mcap = McapWriter::new(&mut file).unwrap();
        mcap.write("/a", "p.M", || vec![7], 5, &[1, 2]).unwrap();
        mcap.write("/a", "p.M", || unreachable!("already described"), 6, &[]).unwrap();
        mcap.write("/b", "p.M", || vec![7], 7, &[]).unwrap();
        let bytes = mcap.bytes() as usize;
        mcap.finish().unwrap();

        // Data end, footer, and the closing magic.
        assert_eq!(file.len(), bytes + 9 + 4 + 9 + 20 + MAGIC.len());
        let mut rest = file.strip_prefix(MAGIC).unwrap().strip_suffix(MAGIC).unwrap();
        let mut records = Vec::new();
        while !rest.is_empty() {
            let len = u64::from_le_bytes(rest[1..9].try_into().unwrap()) as usize;
            records.push((rest[0], &rest[9..9 + len]));
            rest = &rest[9 + len..];
        }
        let ops: Vec<u8> = records.iter().map(|(op, _)| *op).collect();
        assert_eq!(
            ops,
            [
                HEADER, SCHEMA, CHANNEL, MESSAGE, MESSAGE, SCHEMA, CHANNEL, MESSAGE, DATA_END,
                FOOTER,
            ]
        );
        #[rustfmt::skip]
        assert_eq!(records[1].1, [
            1, 0, 3, 0, 0, 0, b'p', b'.', b'M',
            8, 0, 0, 0, b'p', b'r', b'o', b't', b'o', b'b', b'u', b'f', 1, 0, 0, 0, 7,
        ]);
        #[rustfmt::skip]
        assert_eq!(records[3].1, [
            1, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 1, 2,
        ]);
        assert_eq!(records[4].1[2], 1, "sequence counts up on a channel");
        assert_eq!(records[7].1[..6], [2, 0, 0, 0, 0, 0]);
    }
}
