//! What every kind of port has in common: opening it, closing it, and passing on bytes.

use std::io::{self, ErrorKind};
use std::time::Duration;

use keel_core::prelude::*;
use keel_core::schema::hex;

use crate::bytes::{StreamBytes, StreamStatus};
use crate::packets::{pack, unpack, Arriving, LONGEST};

/// How long a read waits for something to arrive, before it's checked whether to stop.
pub const QUIET: Duration = Duration::from_millis(100);
/// How long a port stays closed, at least. Until then, the old reader could still take what's meant for
/// the new one.
const CLOSED: Duration = QUIET.saturating_mul(2);

telemetry! {
    pub struct StreamTlm {
        status: String, HI "Port: {status}" => "Whether the port is open, or why not",
        received: u64 => "Bytes received",
        sent: u64 => "Bytes sent",
        unsent: u64 => "Bytes that couldn't be sent, for example because the port wasn't open",
        damaged: u64 => "Packets that arrived damaged or in part, and were dropped, if `packets` is on",
    }
}

commands! {
    pub enum StreamCmd {
        1 Reopen => "Close the port and open it again",
    }
}

/// The end of an open port that bytes for the device go to.
pub trait Device {
    /// `NotConnected` if there's no device to send to.
    fn send(&mut self, data: &[u8]) -> io::Result<()>;
}

/// A port, open or not, for the component that owns it.
pub struct Connection<D> {
    /// Who gets what arrives.
    to: NodeId,
    /// While it's open.
    device: Option<D>,
    /// Reads until it's dropped. `Tcp` has one before it's open, because that's what opens it.
    source: Option<Source>,
    closed_at: Duration,
    /// Whether to keep each `StreamBytes` whole, which the other side must do too.
    pub packets: bool,
    arriving: Arriving,
}

impl<D: Device> Connection<D> {
    /// Not open yet.
    pub fn new(to: NodeId) -> Self {
        Self {
            to,
            device: None,
            source: None,
            closed_at: Duration::ZERO,
            packets: false,
            arriving: Arriving::default(),
        }
    }

    pub fn device(&self) -> Option<&D> {
        self.device.as_ref()
    }

    /// Opens the port called `name` with `open`, unless it's open already or was closed just now. An empty
    /// `name` means that the port isn't set.
    pub fn check<C: Component<Tlm = StreamTlm>>(
        &mut self,
        ctx: &mut Context<C>,
        name: &str,
        open: impl FnOnce(&Context<C>) -> io::Result<(D, Source)>,
    ) {
        if self.device.is_some() || ctx.now() - self.closed_at < CLOSED {
            return;
        }
        if name.is_empty() {
            return tlm!(ctx, status = "not connected".to_string());
        }
        match open(ctx) {
            Ok((device, source)) => {
                self.read_from(source);
                self.opened(ctx, name, device);
            }
            Err(error) => tlm!(ctx, status = format!("can't open {name}: {error}")),
        }
    }

    /// Reads from `source` until the port is closed.
    pub fn read_from(&mut self, source: Source) {
        self.source = Some(source);
    }

    /// The port called `name` is open now.
    pub fn opened<C: Component<Tlm = StreamTlm>>(&mut self, ctx: &mut Context<C>, name: &str, device: D) {
        self.device = Some(device);
        // The rest of an old packet won't come.
        self.arriving = Arriving::default();
        tlm!(ctx, status = format!("open, {name}"));
        send!(ctx, self.to, StreamStatus { open: true });
    }

    /// The port isn't open, and why. Its source goes on, and can open it again.
    pub fn lost<C: Component<Tlm = StreamTlm>>(&mut self, ctx: &mut Context<C>, why: String) {
        if self.device.take().is_some() {
            send!(ctx, self.to, StreamStatus { open: false });
        }
        tlm!(ctx, status = why);
    }

    /// The next `check` opens it again.
    pub fn close<C: Component<Tlm = StreamTlm>>(&mut self, ctx: &mut Context<C>) {
        self.source = None;
        self.closed_at = ctx.now();
        self.lost(ctx, "closed".to_string());
    }

    /// Passes on what the device sent, and logs it if `print`.
    pub fn received<C: Component<Tlm = StreamTlm>>(
        &mut self,
        ctx: &mut Context<C>,
        data: Vec<u8>,
        print: bool,
    ) {
        tlm!(ctx, received += data.len() as u64);
        if print {
            log!(ctx, HI, "{}", readable(&data));
        }
        if !self.packets {
            send!(ctx, self.to, StreamBytes { data });
            return;
        }
        for packed in self.arriving.add(&data) {
            match unpack(&packed) {
                Some(data) => {
                    send!(ctx, self.to, StreamBytes { data });
                }
                None => tlm!(ctx, damaged += 1),
            }
        }
    }

    /// Sends bytes to the device.
    pub fn write<C: Component<Tlm = StreamTlm>>(&mut self, ctx: &mut Context<C>, mut data: Vec<u8>) {
        if self.packets {
            if data.len() > LONGEST {
                tlm!(ctx, unsent += data.len() as u64);
                log!(ctx, WARN, "Can't send {} bytes: the most in a packet is {LONGEST}", data.len());
                return;
            }
            data = pack(&data);
        }
        let size = data.len() as u64;
        let result = match &mut self.device {
            Some(device) => device.send(&data),
            None => Err(ErrorKind::NotConnected.into()),
        };
        match result {
            Ok(()) => tlm!(ctx, sent += size),
            Err(error) => {
                tlm!(ctx, unsent += size);
                // Without a device, that could be a line for every message, and the telemetry and params
                // already say it.
                if error.kind() != ErrorKind::NotConnected {
                    log!(ctx, WARN, "Can't send: {error}");
                }
            }
        }
    }
}

/// As text on one line, or in hex if it isn't text.
fn readable(data: &[u8]) -> String {
    let is_text = |c: char| !c.is_control() || matches!(c, '\r' | '\n' | '\t');
    match std::str::from_utf8(data) {
        Ok(text) if text.chars().all(is_text) => text.escape_debug().to_string(),
        _ => hex(data),
    }
}
