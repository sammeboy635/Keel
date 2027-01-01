use keel_core::prelude::*;

use crate::bytes::StreamBytes;
use crate::connection::{Connection, StreamCmd, StreamTlm};
use crate::port::Port;

params! {
    pub struct SerialParams {
        path: String = String::new() => "Such as /dev/ttyUSB0 or /dev/cu.usbmodem1 (empty = not connected)",
        baud: u32 = 115_200, 4_800..=4_000_000 => "Speed, the same as the device's",
        packets: bool = false => "Keep each `StreamBytes` whole, for a port between two keel programs (the same on both sides)",
        print: bool = false => "Log everything that arrives, for testing",
    }
}

events! {
    pub enum SerialEvent {
        Cmd(StreamCmd),
        PathChanged on SerialParams.path,
        BaudChanged on SerialParams.baud,
        /// Someone sent this port bytes for its device.
        Write(StreamBytes),
        /// The device sent these bytes.
        Read(Vec<u8>),
        /// Reading failed, for example because the device was unplugged.
        Stopped,
        /// Time to open the port, if it isn't open.
        Check every 1 s,
    }
}

/// A serial port, with 8 data bits, no parity, 1 stop bit, and no flow control.
///
/// It opens once `path` is set. If the device is unplugged, it opens again when it's back. On macOS,
/// use the `/dev/cu.*` name: opening `/dev/tty.*` can wait forever.
///
/// A serial port doesn't keep each `StreamBytes` whole: two can arrive as one, or one in parts. Turn on
/// `packets` if a program that does the same is on the other side, as a `Link` needs.
pub struct Serial {
    /// Who gets the bytes that arrive, as `StreamBytes`, and hears when the port opens or closes, as
    /// `StreamStatus`. Not `ALL_NODES`: every other port would pass the bytes on to its device.
    pub to: NodeId,
}

impl Component for Serial {
    type Event = SerialEvent;
    type Params = SerialParams;
    type Tlm = StreamTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let mut connection = Connection::<Port>::new(self.to);

        while let Some(event) = ctx.next().await {
            let SerialParams { path, baud, packets, print } = ctx.params();
            connection.packets = packets;
            match event {
                SerialEvent::Read(data) => connection.received(&mut ctx, data, print),
                SerialEvent::Write(bytes) => connection.write(&mut ctx, bytes.data),
                SerialEvent::BaudChanged => {
                    // If it isn't open, it opens with the new speed.
                    if let Some(Err(error)) = connection.device().map(|port| port.set_baud(baud)) {
                        log!(ctx, WARN, "Can't change the baud rate: {error}");
                    }
                }
                SerialEvent::PathChanged
                | SerialEvent::Stopped
                | SerialEvent::Cmd(StreamCmd::Reopen) => connection.close(&mut ctx),
                SerialEvent::Check => connection.check(&mut ctx, &path, |ctx| {
                    let (port, mut reader) = Port::open(&path, baud)?;
                    let read = move || reader.read().map(SerialEvent::Read);
                    Ok((port, ctx.source(read, SerialEvent::Stopped)))
                }),
            }
        }
    }
}
