//! The component: what it sends, receives and can be told, and its loop.

use std::collections::VecDeque;
use std::io;
use std::mem;

use keel_core::prelude::*;
use keel_stream::{StreamBytes, StreamStatus};

use crate::radio::{
    Bandwidth, Error, HeltecV4, Outcome, Packet, Radio, Settings, MAX_PACKET,
};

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
        too_long: u32 => "Packets that weren't sent because they were over 255 bytes",
        dropped: u32 => "Packets that weren't sent: too many waiting, or the radio was off or failed",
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
        Cmd(LoraCmd),
        /// Someone sent this to put on the air, as one packet.
        Send(StreamBytes),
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

/// Owns the radio. It listens whenever it isn't sending. Each `StreamBytes` is one packet, up to 255 bytes,
/// and those can get lost on the way.
pub struct Lora {
    /// Who gets the packets that arrive, as `StreamBytes`, and hears when the radio goes on or off, as
    /// `StreamStatus`. Not `ALL_NODES`: every other port would pass the bytes on to its device.
    pub to: NodeId,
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
        let mut station = Station {
            to: self.to,
            radio,
            waiting: VecDeque::new(),
            sending: false,
            settings_changed: false,
        };
        let wait = move || event_pin.wait().map(|()| LoraEvent::Radio).map_err(io::Error::other);
        let _source =
            board::with_thread_name(c"lora_radio", || ctx.source(wait, LoraEvent::Stopped));
        station.switch(&mut ctx);

        while let Some(event) = ctx.next().await {
            match event {
                LoraEvent::Cmd(LoraCmd::Send { text }) => {
                    if !ctx.params().enabled {
                        log!(ctx, WARN, "Can't send: the radio is off");
                    }
                    station.queue(text.into_bytes(), &mut ctx);
                }
                LoraEvent::Send(StreamBytes { data }) => station.queue(data, &mut ctx),
                LoraEvent::Switched => station.switch(&mut ctx),
                LoraEvent::SettingsChanged => station.settings_changed = true,
                LoraEvent::Retry if ctx.params().enabled => station.switch(&mut ctx),
                LoraEvent::Radio | LoraEvent::Stopped | LoraEvent::Retry => {}
            }
            // Any of these can mean that the radio has something for us, or something new to do.
            if ctx.tlm.working {
                if let Err(error) = station.check(&mut ctx) {
                    station.failed(error, &mut ctx);
                }
            }
        }
    }
}

/// The radio, and what it's doing.
struct Station {
    to: NodeId,
    radio: Radio,
    waiting: VecDeque<Vec<u8>>,
    sending: bool,
    /// They're used once nothing is being sent.
    settings_changed: bool,
}

impl Station {
    /// Turns the radio on or off, as `enabled` says. If it's already on, nothing changes.
    fn switch(&mut self, ctx: &mut Context<Lora>) {
        if !ctx.params().enabled {
            self.stop(ctx);
        } else if !ctx.tlm.working {
            self.start(ctx);
        }
    }

    fn stop(&mut self, ctx: &mut Context<Lora>) {
        self.not_working(ctx);
        tlm!(ctx, dropped += self.waiting.len() as u32, waiting = 0);
        self.waiting.clear();
        if let Err(error) = self.radio.turn_off() {
            log!(ctx, WARN, "Can't turn the radio off: {error}");
        }
    }

    fn start(&mut self, ctx: &mut Context<Lora>) {
        self.settings_changed = false;
        let settings = settings(&ctx.params());
        let started = self.radio.start(&settings).and_then(|()| self.radio.listen());
        match started {
            Ok(()) => {
                tlm!(ctx, working = true);
                send!(ctx, self.to, StreamStatus { open: true });
            }
            Err(error) => self.failed(error, ctx),
        }
    }

    fn failed(&mut self, error: Error, ctx: &mut Context<Lora>) {
        log!(ctx, WARN, "Will try again: {error}");
        self.not_working(ctx);
    }

    fn not_working(&mut self, ctx: &mut Context<Lora>) {
        if ctx.tlm.working {
            tlm!(ctx, working = false);
            send!(ctx, self.to, StreamStatus { open: false });
        }
        self.lose_packet(ctx);
    }

    /// The one that it was sending, if any, won't get out.
    fn lose_packet(&mut self, ctx: &mut Context<Lora>) {
        if mem::take(&mut self.sending) {
            tlm!(ctx, dropped += 1);
        }
    }

    fn queue(&mut self, data: Vec<u8>, ctx: &mut Context<Lora>) {
        let LoraParams { enabled, max_waiting, .. } = ctx.params();
        if !enabled {
            // Only counted, like at any closed port, or it could be a line for every message.
            return tlm!(ctx, dropped += 1);
        }
        if data.len() > MAX_PACKET {
            log!(ctx, WARN, "Can't send {} bytes: the most is {MAX_PACKET}", data.len());
            return tlm!(ctx, too_long += 1);
        }
        if self.waiting.len() >= max_waiting as usize {
            log!(ctx, WARN, "Can't send: {} packets are already waiting", self.waiting.len());
        } else {
            self.waiting.push_back(data);
            return tlm!(ctx, waiting = self.waiting.len() as u32);
        }
        tlm!(ctx, dropped += 1);
    }

    /// Handles what the radio did, then gives it the next thing to do.
    fn check(&mut self, ctx: &mut Context<Lora>) -> Result<(), Error> {
        while let Some(outcome) = self.radio.outcome()? {
            match outcome {
                Outcome::Received(packet) => self.received(packet, ctx),
                Outcome::Damaged => tlm!(ctx, damaged += 1),
                Outcome::Sent => {
                    self.sending = false;
                    tlm!(ctx, sent += 1);
                    self.radio.listen()?;
                }
                Outcome::NotSent => {
                    log!(ctx, WARN, "The radio didn't finish sending a packet");
                    self.lose_packet(ctx);
                    self.radio.listen()?;
                }
            }
        }
        if self.sending {
            return Ok(());
        }
        if self.settings_changed {
            self.settings_changed = false;
            self.radio.configure(&settings(&ctx.params()))?;
            self.radio.listen()?;
        }
        if let Some(data) = self.waiting.pop_front() {
            self.sending = true;
            tlm!(ctx, waiting = self.waiting.len() as u32);
            self.radio.send(&data)?;
        }
        Ok(())
    }

    fn received(&self, packet: Packet, ctx: &mut Context<Lora>) {
        let Packet { data, rssi_dbm, snr_db } = packet;
        log!(ctx, LO, "Received {} bytes at {rssi_dbm} dBm: {}", data.len(), data.escape_ascii());
        tlm!(ctx, received += 1, rssi_dbm = rssi_dbm, snr_db = snr_db);
        send!(ctx, self.to, StreamBytes { data });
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
