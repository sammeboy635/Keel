//! What every kind of port has in common: opening it, closing it, and passing on bytes.

use std::io::{self, ErrorKind};
use std::mem;
use std::time::Duration;

use keel_core::prelude::*;
use keel_core::schema::hex;

use crate::bytes::{StreamBytes, StreamStatus};
use crate::layer::Layers;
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
        compress_before: u64 => "Bytes before `Compress` made them smaller, both ways together",
        compress_after: u64 => "Bytes that were left of those",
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
    /// What to call it, while it's open.
    name: String,
    /// Whether `to` knows that it's open, which it hears once the layers are ready.
    is_ready: bool,
    /// Whether the layers ended the connection. The status already says why.
    is_refused: bool,
    /// Reads until it's dropped. `Tcp` has one before it's open, because that's what opens it.
    source: Option<Source>,
    closed_at: Duration,
    /// What changes each packet on its way.
    layers: Layers,
    /// Whether to keep each `StreamBytes` whole, which the other side must do too. Layers always need that.
    pub packets: bool,
    arriving: Arriving,
}

impl<D: Device> Connection<D> {
    /// Not open yet.
    pub fn new(to: NodeId) -> Self {
        Self::with_layers(to, Layers::new(Vec::new()))
    }

    pub fn with_layers(to: NodeId, layers: Layers) -> Self {
        Self {
            to,
            device: None,
            name: String::new(),
            is_ready: false,
            is_refused: false,
            source: None,
            closed_at: Duration::ZERO,
            layers,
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

    /// The port called `name` is open now. `to` hears that once the layers are ready.
    pub fn opened<C: Component<Tlm = StreamTlm>>(&mut self, ctx: &mut Context<C>, name: &str, device: D) {
        self.device = Some(device);
        self.name = name.to_string();
        self.is_refused = false;
        // The rest of an old packet won't come.
        self.arriving = Arriving::default();
        self.run_layers(ctx, |layers, out| layers.start(out));
    }

    /// Call it once a second if it has layers.
    pub fn tick<C: Component<Tlm = StreamTlm>>(&mut self, ctx: &mut Context<C>) {
        // Only now, and not for each packet, because every change is a message.
        if let Some(sizes) = self.layers.sizes() {
            ctx.update_tlm(|tlm| {
                tlm.compress_before = sizes.before;
                tlm.compress_after = sizes.after;
            });
        }
        if self.device.is_some() {
            self.run_layers(ctx, |layers, out| layers.tick(out));
        }
    }

    /// Has the layers do something, sends what they want to send, and tells `to` once they're ready. An error
    /// closes the device.
    fn run_layers<C: Component<Tlm = StreamTlm>, T>(
        &mut self,
        ctx: &mut Context<C>,
        run: impl FnOnce(&mut Layers, &mut Vec<Vec<u8>>) -> Result<T, String>,
    ) -> Option<T> {
        let mut out = Vec::new();
        let result = run(&mut self.layers, &mut out);
        for packet in out {
            self.write_bytes(ctx, &pack(&packet));
        }
        match result {
            Ok(done) => {
                if !self.is_ready && self.layers.are_ready() {
                    self.is_ready = true;
                    tlm!(ctx, status = format!("open, {}", self.name));
                    send!(ctx, self.to, StreamStatus { open: true });
                }
                Some(done)
            }
            Err(why) => {
                self.lost(ctx, why);
                self.is_refused = true;
                None
            }
        }
    }

    /// The port isn't open, and why. Its source goes on, and can open it again.
    pub fn lost<C: Component<Tlm = StreamTlm>>(&mut self, ctx: &mut Context<C>, why: String) {
        self.device = None;
        if mem::take(&mut self.is_ready) {
            send!(ctx, self.to, StreamStatus { open: false });
        }
        if !mem::take(&mut self.is_refused) {
            tlm!(ctx, status = why);
        }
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
        if !self.has_packets() {
            send!(ctx, self.to, StreamBytes { data });
            return;
        }
        for packed in self.arriving.add(&data) {
            let Some(packet) = unpack(&packed) else {
                tlm!(ctx, damaged += 1);
                continue;
            };
            // A layer may have ended it at the last packet.
            if self.device.is_none() {
                return;
            }
            let data = self.run_layers(ctx, |layers, out| layers.receive(packet, out));
            if let Some(Some(data)) = data {
                send!(ctx, self.to, StreamBytes { data });
            }
        }
    }

    /// Sends bytes to the device.
    pub fn write<C: Component<Tlm = StreamTlm>>(&mut self, ctx: &mut Context<C>, mut data: Vec<u8>) {
        if self.has_packets() {
            if !self.is_ready {
                tlm!(ctx, unsent += data.len() as u64);
                return;
            }
            if data.len() > LONGEST {
                tlm!(ctx, unsent += data.len() as u64);
                log!(ctx, WARN, "Can't send {} bytes: the most in a packet is {LONGEST}", data.len());
                return;
            }
            let size = data.len() as u64;
            let Some(changed) = self.run_layers(ctx, |layers, _| layers.send(data)) else {
                tlm!(ctx, unsent += size);
                return;
            };
            data = pack(&changed);
        }
        self.write_bytes(ctx, &data);
    }

    fn has_packets(&self) -> bool {
        self.packets || !self.layers.is_empty()
    }

    fn write_bytes<C: Component<Tlm = StreamTlm>>(&mut self, ctx: &mut Context<C>, data: &[u8]) {
        let size = data.len() as u64;
        let result = match &mut self.device {
            Some(device) => device.send(data),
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
