//! Tries out the radio link between two boards, and measures how good it is.

use std::time::Duration;

use keel_core::prelude::*;

use crate::lora::{LoraReceived, LoraSend, LoraSent};

/// Packets start with this, so that others aren't mistaken for them.
const MARK: &[u8] = b"ping";
/// The number of an answer in `LoraSend`. Those of pings start at 1.
const NOT_A_PING: u32 = 0;
/// How long the board that sent a ping gets to start listening again, before it's answered.
const TURN_AROUND: Duration = Duration::from_millis(20);
/// How long both boards take besides that and the time on the air, with some to spare.
const MARGIN: Duration = Duration::from_millis(100);

messages! {
    /// What goes over the air, after `MARK`. It isn't sent on the bus.
    ///
    /// An answer has the `number` of its ping, and `rssi_dbm` is how strong that was when it arrived.
    0 PingPacket { 1 number: u32, 2 is_answer: bool, 3 rssi_dbm: f64 }
}

params! {
    pub struct LoraPingParams {
        pause_ms: u32 = 1000, 100..=600_000 => "Milliseconds between an answer and the next ping",
    }
}

telemetry! {
    pub struct LoraPingTlm {
        running: bool, HI "Running: {running}" => "Sending pings",
        sent: u32 => "Pings given to the radio since the last start",
        answered: u32 => "Those that were answered",
        lost: u32 => "Those that went out but weren't answered; either the ping or its answer was lost",
        lost_percent: f64 => "% that were lost",
        round_trip_ms: f64 => "Milliseconds from the last answered ping to its answer",
        rssi_here_dbm: f64 => "How strong the last answer was here",
        rssi_there_dbm: f64 => "How strong its ping was at the other board",
        heard: u32 => "Pings from the other board, which this one answers",
    }
}

commands! {
    pub enum LoraPingCmd {
        1 Start => "Start again from 0, and send pings until it's stopped. Needs an antenna",
        2 Stop => "Stop sending pings; it still answers those from the other board",
    }
}

events! {
    pub enum LoraPingEvent {
        Cmd(LoraPingCmd),
        Heard(Msg<LoraReceived>) from bus,
        /// The radio sent something, or couldn't.
        Sent(Msg<LoraSent>) from bus,
        /// Time for the next ping.
        SendPing,
        /// The last ping wasn't answered in time.
        GiveUp,
        /// The other board is listening again.
        SendAnswer,
    }
}

/// Answers every ping it hears, and sends its own once it's told to `Start`. For two boards that both
/// run this: start it on one of them.
///
/// Only one radio can send at a time, so it waits for each answer before it sends the next ping.
pub struct LoraPing {
    /// The node with the radio.
    pub lora: NodeId,
}

impl Component for LoraPing {
    type Event = LoraPingEvent;
    type Params = LoraPingParams;
    type Tlm = LoraPingTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let next_ping = ctx.timer(|| LoraPingEvent::SendPing);
        let timeout = ctx.timer(|| LoraPingEvent::GiveUp);
        let turn_around = ctx.timer(|| LoraPingEvent::SendAnswer);
        // When the ping that has no answer yet was sent.
        let mut sent_at = None;
        let mut answer = None;

        while let Some(event) = ctx.next().await {
            match event {
                LoraPingEvent::Cmd(LoraPingCmd::Start) => {
                    ctx.tlm.update(|t| {
                        *t = LoraPingTlm { running: true, heard: t.heard, ..Default::default() };
                    });
                    sent_at = None;
                    ctx.stop(&timeout);
                    ctx.start_once(&next_ping, Duration::ZERO);
                }
                LoraPingEvent::Cmd(LoraPingCmd::Stop) => {
                    sent_at = None;
                    ctx.stop(&timeout);
                    ctx.stop(&next_ping);
                    tlm!(ctx, running = false);
                    let LoraPingTlm { answered, lost, lost_percent, .. } = &*ctx.tlm;
                    log!(ctx, HI, "{answered} answered, {lost} lost ({lost_percent}%)");
                }

                LoraPingEvent::SendPing => {
                    tlm!(ctx, sent += 1);
                    let ping = PingPacket { number: ctx.tlm.sent, ..Default::default() };
                    send!(ctx, self.lora, packed(&ping, ping.number));
                    sent_at = Some(ctx.now());
                }
                LoraPingEvent::Sent(sent) => {
                    let LoraSent { number, ok, air_time_us } = sent.contents;
                    if number != ctx.tlm.sent || sent_at.is_none() {
                        // An answer, or a ping from before a stop.
                    } else if ok {
                        // An answer is longer than its ping, but less than twice as long.
                        ctx.start_once(&timeout, 2 * air_time_us + MARGIN);
                    } else {
                        sent_at = None;
                        log!(ctx, HI, "Ping {number} couldn't be sent");
                        ctx.start_once(&next_ping, pause(&ctx));
                    }
                }
                LoraPingEvent::GiveUp => {
                    sent_at = None;
                    tlm!(ctx, lost += 1);
                    update_lost_percent(&mut ctx);
                    log!(ctx, HI, "Ping {} wasn't answered", ctx.tlm.sent);
                    ctx.start_once(&next_ping, pause(&ctx));
                }

                LoraPingEvent::Heard(heard) => {
                    let LoraReceived { data, rssi_dbm, .. } = heard.contents;
                    let Some(packet) = unpacked(&data) else { continue };
                    if !packet.is_answer {
                        tlm!(ctx, heard += 1);
                        answer = Some(PingPacket { is_answer: true, rssi_dbm, ..packet });
                        ctx.start_once(&turn_around, TURN_AROUND);
                        continue;
                    }
                    // Others are too late, or for another board.
                    if packet.number != ctx.tlm.sent {
                        continue;
                    }
                    let Some(sent_at) = sent_at.take() else { continue };
                    ctx.stop(&timeout);
                    let round_trip_ms = (ctx.now() - sent_at).as_millis() as f64;
                    let there = packet.rssi_dbm;
                    tlm!(
                        ctx,
                        answered += 1,
                        round_trip_ms = round_trip_ms,
                        rssi_here_dbm = rssi_dbm,
                        rssi_there_dbm = there,
                    );
                    update_lost_percent(&mut ctx);
                    log!(
                        ctx,
                        LO,
                        "Ping {} answered after {round_trip_ms} ms: {rssi_dbm} dBm here, {there} there",
                        packet.number
                    );
                    ctx.start_once(&next_ping, pause(&ctx));
                }
                LoraPingEvent::SendAnswer => {
                    if let Some(answer) = answer.take() {
                        send!(ctx, self.lora, packed(&answer, NOT_A_PING));
                    }
                }
            }
        }
    }
}

fn pause(ctx: &Context<LoraPing>) -> Duration {
    Duration::from_millis(ctx.params().pause_ms.into())
}

/// To a tenth of a percent.
fn update_lost_percent(ctx: &mut Context<LoraPing>) {
    let LoraPingTlm { answered, lost, .. } = *ctx.tlm;
    let part = f64::from(lost) / f64::from(answered + lost);
    tlm!(ctx, lost_percent = (part * 1000.0).round() / 10.0);
}

/// `number` is for the `LoraSent` that comes back.
fn packed(packet: &PingPacket, number: u32) -> LoraSend {
    LoraSend { data: [MARK, &packet.to_bytes()].concat(), number }
}

/// `None` if it's a packet from something else.
fn unpacked(data: &[u8]) -> Option<PingPacket> {
    PingPacket::decode(data.strip_prefix(MARK)?).ok()
}
