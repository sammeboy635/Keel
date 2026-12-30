//! The component: what it sends, receives and can be told, and its loop.

use std::collections::VecDeque;

use keel_core::prelude::*;

use crate::radio::{
    Bandwidth, Error, HeltecV4, Outcome, Packet, Radio, Settings, MAX_PACKET,
};

messages! {
    /// Asks `lora` to send this, up to 255 bytes. It can get lost on the way.
    110 LoraSend { 1 data: Vec<u8> }
    /// The radio received this.
    ///
    /// `rssi_dbm` is how strong it was after the board's amplifier, which adds about 17 to 21 dB.
    /// `snr_db` is how far it was above the noise. LoRa can still read some that are below it.
    111 LoraReceived { 1 data: Vec<u8>, 2 rssi_dbm: f64, 3 snr_db: f64 }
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
        Cmd(LoraCmd),
        Send(LoraSend) from bus,
        Switched on LoraParams.enabled,
        SettingsChanged on LoraParams.{frequency_khz, bandwidth, spreading_factor, power_dbm},
        /// The radio keeps a packet until it's read, so it needs no thread that waits for one.
        Check every 10 ms,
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
        let radio = match Radio::new(self.board) {
            Ok(radio) => radio,
            Err(error) => return log!(ctx, WARN, "Can't use the radio: {error}"),
        };
        log!(ctx, HI, "The amplifier is a {}", radio.amplifier());
        let mut link =
            Link { radio, waiting: VecDeque::new(), sending: false, settings_changed: false };
        link.switch(&mut ctx);

        while let Some(event) = ctx.next().await {
            match event {
                LoraEvent::Cmd(LoraCmd::Send { text }) => link.queue(text.into_bytes(), &mut ctx),
                LoraEvent::Send(send) => link.queue(send.message.data, &mut ctx),
                LoraEvent::Switched => link.switch(&mut ctx),
                LoraEvent::SettingsChanged => link.settings_changed = true,
                LoraEvent::Check if ctx.tlm.working => {
                    if let Err(error) = link.check(&mut ctx) {
                        link.failed(error, &mut ctx);
                    }
                }
                LoraEvent::Retry if ctx.params().enabled => link.switch(&mut ctx),
                LoraEvent::Check | LoraEvent::Retry => {}
            }
        }
    }
}

struct Link {
    radio: Radio,
    waiting: VecDeque<Vec<u8>>,
    sending: bool,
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
        let unsent = self.waiting.len() as u32 + u32::from(self.sending);
        self.waiting.clear();
        self.sending = false;
        tlm!(ctx, working = false, waiting = 0, dropped += unsent);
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
        if self.sending {
            self.sending = false;
            tlm!(ctx, dropped += 1);
        }
        tlm!(ctx, working = false);
    }

    fn queue(&mut self, data: Vec<u8>, ctx: &mut Context<Lora>) {
        let LoraParams { enabled, max_waiting, .. } = ctx.params();
        if !enabled {
            log!(ctx, WARN, "Can't send: the radio is off");
            tlm!(ctx, dropped += 1);
        } else if data.len() > MAX_PACKET {
            log!(ctx, WARN, "Can't send {} bytes: the most is {MAX_PACKET}", data.len());
            tlm!(ctx, dropped += 1);
        } else if self.waiting.len() >= max_waiting as usize {
            log!(ctx, WARN, "Can't send: {} packets are already waiting", self.waiting.len());
            tlm!(ctx, dropped += 1);
        } else {
            self.waiting.push_back(data);
            tlm!(ctx, waiting = self.waiting.len() as u32);
        }
    }

    /// Handles what the radio did, then gives it the next thing to do.
    fn check(&mut self, ctx: &mut Context<Lora>) -> Result<(), Error> {
        match self.radio.outcome()? {
            Some(Outcome::Received(packet)) => publish(packet, ctx),
            Some(Outcome::Damaged) => tlm!(ctx, damaged += 1),
            Some(Outcome::Sent) => {
                self.sending = false;
                tlm!(ctx, sent += 1);
                self.radio.listen()?;
            }
            Some(Outcome::NotSent) => {
                self.sending = false;
                log!(ctx, WARN, "The radio didn't finish sending a packet");
                tlm!(ctx, dropped += 1);
                self.radio.listen()?;
            }
            None => {}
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
