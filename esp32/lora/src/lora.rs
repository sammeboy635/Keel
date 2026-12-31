//! The component: what it sends, receives and can be told, and its loop.

use std::collections::VecDeque;
use std::io;
use std::time::Duration;

use keel_core::prelude::*;

use crate::radio::{
    Bandwidth, Error, HeltecV4, Outcome, Packet, Radio, Settings, MAX_PACKET,
};

messages! {
    /// Asks `lora` to send this, up to 255 bytes. It can get lost on the way.
    ///
    /// `number` isn't sent. It comes back in the `LoraSent`, to tell packets apart.
    110 LoraSend { 1 data: Vec<u8>, 2 number: u32 }
    /// The radio received this.
    ///
    /// `rssi_dbm` is how strong it was after the board's amplifier, which adds about 17 to 21 dB.
    /// `snr_db` is how far it was above the noise. LoRa can still read some that are below it.
    111 LoraReceived { 1 data: Vec<u8>, 2 rssi_dbm: f64, 3 snr_db: f64 }
    /// Tells whoever sent a `LoraSend` what became of it: `ok` once the packet is out, which doesn't
    /// mean that anyone received it. Otherwise it won't be sent.
    ///
    /// `air_time_us` is how long sending took, and the moment until `lora` noticed.
    112 LoraSent { 1 number: u32, 2 ok: bool, 3 air_time_us: Duration }
}

params! {
    pub struct LoraParams {
        enabled: bool = false => "Off turns the radio off at once, and drops what's waiting to be sent",
        frequency_khz: u32 = 915_000, 863_000..=928_000 => "Must be allowed where you are; the same on both sides",
        bandwidth: Bandwidth [Khz125, Khz250, Khz500] = Bandwidth::Khz125 => "The same on both sides (wider is faster, but reaches less far)",
        spreading_factor: u32 = 7, 7..=12 => "The same on both sides (higher reaches further, but each step takes about twice as long)",
        power_dbm: u32 = 14, 4..=28 => "How strongly it sends, at the antenna; must be allowed where you are",
        max_waiting: u32 = 16, 1..=64 => "Packets that can wait to be sent (slow ones take seconds each)",
    }
}

telemetry! {
    pub struct LoraTlm {
        working: bool, HI "Working: {working}" => "The radio is listening or sending; false if it's off or failed",
        sent: u32 => "Packets sent",
        received: u32 => "Packets received",
        damaged: u32 => "Packets that arrived damaged",
        dropped: u32 => "Packets that weren't sent: too long, too many waiting, or the radio was off or failed",
        waiting: u32 => "Packets waiting to be sent",
        rssi_dbm: f64 => "Strength of the last packet received, after the board's amplifier",
        snr_db: f64 => "How far the last packet received was above the noise",
    }
}

commands! {
    pub enum LoraCmd {
        1 Send { text: String } => "Send a word. Needs an antenna",
    }
}

events! {
    pub enum LoraEvent {
        Cmd(LoraCmd) to self,
        Send(Msg<LoraSend>) from bus,
        Switched on LoraParams.enabled,
        SettingsChanged on LoraParams.{frequency_khz, bandwidth, spreading_factor, power_dbm},
        /// The radio received something, or is done sending.
        Radio,
        /// The thread that waits for the radio failed.
        Stopped,
        /// Starts the radio again if it failed.
        Retry every 10 s,
    }
}

/// Owns the radio. It listens whenever it isn't sending.
pub struct Lora {
    pub board: HeltecV4,
}

impl Component for Lora {
    type Event = LoraEvent;
    type Params = LoraParams;
    type Tlm = LoraTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let (radio, mut event_pin) = match Radio::new(self.board) {
            Ok(both) => both,
            Err(error) => return log!(ctx, WARN, "Can't use the radio: {error}"),
        };
        log!(ctx, HI, "The amplifier is a {}", radio.amplifier());
        let mut link =
            Link { radio, waiting: VecDeque::new(), sending: None, settings_changed: false };
        board::name_threads(c"lora_radio");
        let wait = move || event_pin.wait().map(|()| LoraEvent::Radio).map_err(io::Error::other);
        let _source = ctx.source(wait, LoraEvent::Stopped);
        link.switch(&mut ctx);

        while let Some(event) = ctx.next().await {
            match event {
                LoraEvent::Cmd(LoraCmd::Send { text }) => {
                    let origin = Origin { node: ALL_NODES, number: 0 };
                    link.queue(text.into_bytes(), origin, &mut ctx);
                }
                LoraEvent::Send(send) => {
                    let LoraSend { data, number } = send.contents;
                    link.queue(data, Origin { node: send.src, number }, &mut ctx);
                }
                LoraEvent::Switched => link.switch(&mut ctx),
                LoraEvent::SettingsChanged => link.settings_changed = true,
                LoraEvent::Retry if ctx.params().enabled => link.switch(&mut ctx),
                LoraEvent::Radio | LoraEvent::Stopped | LoraEvent::Retry => {}
            }
            // Any of these can mean that the radio has something for us, or something new to do.
            if ctx.tlm.working {
                if let Err(error) = link.check(&mut ctx) {
                    link.failed(error, &mut ctx);
                }
            }
        }
    }
}

/// Where a packet to send came from.
#[derive(Clone, Copy)]
struct Origin {
    /// `ALL_NODES` if nobody is waiting to hear what became of it.
    node: NodeId,
    number: u32,
}

/// The packet that the radio is sending.
struct Sending {
    origin: Origin,
    since: Duration,
}

struct Link {
    radio: Radio,
    waiting: VecDeque<(Vec<u8>, Origin)>,
    sending: Option<Sending>,
    /// They're used once nothing is being sent.
    settings_changed: bool,
}

impl Link {
    /// Turns the radio on or off, as `enabled` says. If it's already on, nothing changes.
    fn switch(&mut self, ctx: &mut Context<Lora>) {
        if !ctx.params().enabled {
            self.stop(ctx);
        } else if !ctx.tlm.working {
            self.start(ctx);
        }
    }

    fn stop(&mut self, ctx: &mut Context<Lora>) {
        tlm!(ctx, working = false, waiting = 0);
        if let Some(sending) = self.sending.take() {
            dropped(sending.origin, ctx);
        }
        for (_, origin) in self.waiting.drain(..) {
            dropped(origin, ctx);
        }
        if let Err(error) = self.radio.turn_off() {
            log!(ctx, WARN, "Can't turn the radio off: {error}");
        }
    }

    fn start(&mut self, ctx: &mut Context<Lora>) {
        self.settings_changed = false;
        let settings = settings(&ctx.params());
        let started = self.radio.start(&settings).and_then(|()| self.radio.listen());
        match started {
            Ok(()) => tlm!(ctx, working = true),
            Err(error) => self.failed(error, ctx),
        }
    }

    fn failed(&mut self, error: Error, ctx: &mut Context<Lora>) {
        log!(ctx, WARN, "Will try again: {error}");
        tlm!(ctx, working = false);
        if let Some(sending) = self.sending.take() {
            dropped(sending.origin, ctx);
        }
    }

    fn queue(&mut self, data: Vec<u8>, origin: Origin, ctx: &mut Context<Lora>) {
        let LoraParams { enabled, max_waiting, .. } = ctx.params();
        if !enabled {
            log!(ctx, WARN, "Can't send: the radio is off");
            dropped(origin, ctx);
        } else if data.len() > MAX_PACKET {
            log!(ctx, WARN, "Can't send {} bytes: the most is {MAX_PACKET}", data.len());
            dropped(origin, ctx);
        } else if self.waiting.len() >= max_waiting as usize {
            log!(ctx, WARN, "Can't send: {} packets are already waiting", self.waiting.len());
            dropped(origin, ctx);
        } else {
            self.waiting.push_back((data, origin));
            tlm!(ctx, waiting = self.waiting.len() as u32);
        }
    }

    /// Handles what the radio did, then gives it the next thing to do.
    fn check(&mut self, ctx: &mut Context<Lora>) -> Result<(), Error> {
        while let Some(outcome) = self.radio.outcome()? {
            match outcome {
                Outcome::Received(packet) => publish(packet, ctx),
                Outcome::Damaged => tlm!(ctx, damaged += 1),
                Outcome::Sent => {
                    if let Some(Sending { origin, since }) = self.sending.take() {
                        tlm!(ctx, sent += 1);
                        report(origin, true, ctx.now() - since, ctx);
                    }
                    self.radio.listen()?;
                }
                Outcome::NotSent => {
                    log!(ctx, WARN, "The radio didn't finish sending a packet");
                    if let Some(sending) = self.sending.take() {
                        dropped(sending.origin, ctx);
                    }
                    self.radio.listen()?;
                }
            }
        }
        if self.sending.is_some() {
            return Ok(());
        }
        if self.settings_changed {
            self.settings_changed = false;
            self.radio.configure(&settings(&ctx.params()))?;
            self.radio.listen()?;
        }
        if let Some((data, origin)) = self.waiting.pop_front() {
            self.sending = Some(Sending { origin, since: ctx.now() });
            tlm!(ctx, waiting = self.waiting.len() as u32);
            self.radio.send(&data)?;
        }
        Ok(())
    }
}

fn dropped(origin: Origin, ctx: &mut Context<Lora>) {
    tlm!(ctx, dropped += 1);
    report(origin, false, Duration::ZERO, ctx);
}

/// Tells whoever sent the packet what became of it.
fn report(origin: Origin, ok: bool, air_time_us: Duration, ctx: &mut Context<Lora>) {
    if origin.node != ALL_NODES {
        send!(ctx, origin.node, LoraSent { number: origin.number, ok, air_time_us });
    }
}

fn settings(params: &LoraParams) -> Settings {
    Settings {
        frequency_khz: params.frequency_khz,
        bandwidth: params.bandwidth,
        // The ranges in `params!` make both fit.
        spreading_factor: params.spreading_factor as u8,
        power_dbm: params.power_dbm as i8,
    }
}

fn publish(packet: Packet, ctx: &mut Context<Lora>) {
    let Packet { data, rssi_dbm, snr_db } = packet;
    log!(ctx, LO, "Received {} bytes at {rssi_dbm} dBm: {}", data.len(), data.escape_ascii());
    tlm!(ctx, received += 1, rssi_dbm = rssi_dbm, snr_db = snr_db);
    send!(ctx, ALL_NODES, LoraReceived { data, rssi_dbm, snr_db });
}
