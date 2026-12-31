use std::time::Duration;

use keel_core::prelude::*;

use crate::bytes::{StreamBytes, StreamStatus};
use crate::common::{readable, CLOSED};
use crate::port::Port;

params! {
    pub struct SerialParams {
        path: String = String::new() => "Such as /dev/ttyUSB0 or /dev/cu.usbmodem1 (empty = not connected)",
        baud: u32 = 115_200, 4_800..=4_000_000 => "Speed, the same as the device's",
        print: bool = false => "Log everything that arrives, for testing",
    }
}

telemetry! {
    pub struct SerialTlm {
        status: String, HI "Port: {status}" => "Whether the port is open, or why not",
        received: u64 => "Bytes received",
        sent: u64 => "Bytes sent",
        unsent: u64 => "Bytes that couldn't be sent, for example because the port wasn't open",
    }
}

commands! {
    pub enum SerialCmd {
        1 Reopen => "Close the port and open it again",
    }
}

events! {
    pub enum SerialEvent {
        Cmd(SerialCmd) to self,
        PathChanged on SerialParams.path,
        BaudChanged on SerialParams.baud,
        /// Someone sent this port bytes for its device.
        Write(StreamBytes) to self,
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
pub struct Serial {
    /// Who gets the bytes that arrive, as `StreamBytes`, and hears when the port opens or closes, as
    /// `StreamStatus`.
    pub to: NodeId,
}

/// A port that's open.
struct Connection {
    port: Port,
    /// Reads until it's dropped.
    _reader: Source,
}

impl Component for Serial {
    type Event = SerialEvent;
    type Params = SerialParams;
    type Tlm = SerialTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let mut connection: Option<Connection> = None;
        let mut closed_at = Duration::ZERO;

        while let Some(event) = ctx.next().await {
            match event {
                SerialEvent::Read(data) => {
                    tlm!(ctx, received += data.len() as u64);
                    if ctx.params().print {
                        log!(ctx, HI, "{}", readable(&data));
                    }
                    send!(ctx, self.to, StreamBytes { data });
                }
                SerialEvent::Write(bytes) => write(&mut connection, &bytes.data, &mut ctx),
                SerialEvent::BaudChanged => {
                    // If it isn't open, it opens with the new speed.
                    if let Some(open) = &connection {
                        if let Err(error) = open.port.set_baud(ctx.params().baud) {
                            log!(ctx, WARN, "Can't change the baud rate: {error}");
                        }
                    }
                }
                // The next `Check` opens it again.
                SerialEvent::PathChanged
                | SerialEvent::Stopped
                | SerialEvent::Cmd(SerialCmd::Reopen) => {
                    if connection.take().is_some() {
                        send!(ctx, self.to, StreamStatus { open: false });
                    }
                    closed_at = ctx.now();
                    tlm!(ctx, status = "closed".to_string());
                }
                SerialEvent::Check => {
                    if connection.is_none() && ctx.now() - closed_at >= CLOSED {
                        connection = open(&mut ctx);
                        if connection.is_some() {
                            send!(ctx, self.to, StreamStatus { open: true });
                        }
                    }
                }
            }
        }
    }
}

/// `None` if no path is set or it can't be opened. Telemetry says which.
fn open(ctx: &mut Context<Serial>) -> Option<Connection> {
    let SerialParams { path, baud, .. } = ctx.params();
    if path.is_empty() {
        tlm!(ctx, status = "not connected".to_string());
        return None;
    }
    match Port::open(&path, baud) {
        Ok((port, mut reader)) => {
            tlm!(ctx, status = format!("open, {path}"));
            let read = move || reader.read().map(SerialEvent::Read);
            Some(Connection { port, _reader: ctx.source(read, SerialEvent::Stopped) })
        }
        Err(error) => {
            tlm!(ctx, status = format!("can't open {path}: {error}"));
            None
        }
    }
}

fn write(connection: &mut Option<Connection>, data: &[u8], ctx: &mut Context<Serial>) {
    let size = data.len() as u64;
    // Not logged, because that could be a line for every message. `status` already says it.
    let Some(open) = connection else { return tlm!(ctx, unsent += size) };
    match open.port.write(data) {
        Ok(()) => tlm!(ctx, sent += size),
        Err(error) => {
            tlm!(ctx, unsent += size);
            log!(ctx, WARN, "Can't send: {error}");
        }
    }
}
