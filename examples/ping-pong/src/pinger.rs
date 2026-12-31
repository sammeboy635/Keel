use std::time::Duration;

use keel_core::prelude::*;
use crate::messages::{PingMsg, PongMsg};

params! {
    pub struct PingerParams {
        interval_ms: u32 = 1000, 0..=60_000 => "Milliseconds between automatic pings (0 pauses)",
        max_pings: u32 = 0, 0..=1_000_000 => "Stop automatically after this many pings (0 = unlimited)",
    }
}

telemetry! {
    pub struct PingerTlm {
        limit_stops: u32, HI "Reached max_pings: {sent_this_run} sent" => "Times max_pings stopped it",
        running: bool, HI "Running: {running}" => "Automatic pinging is on",
        sent: u32, LO "Sent ping #{sent}" => "Pings sent",
        sent_this_run: u32 => "Pings sent since the last start",
        received: u32, LO "Received pong: {last_pong} ({received} total)" => "Pongs received",
        last_pong: u32 => "Count in the latest pong",
        round_trip_ms: f64 => "Milliseconds from sending a ping to its pong, for the latest one",
    }
}

commands! {
    pub enum PingerCmd {
        1 Start => "Start automatic pinging",
        2 Stop => "Stop automatic pinging",
        3 Send { count: u32 = 0 } => "Send one ping",
    }
}

events! {
    pub enum PingerEvent {
        Cmd(PingerCmd) to self,
        IntervalChanged on PingerParams.interval_ms,
        Pong(PongMsg) from Pinger.ponger,
        /// Time to send the next automatic ping.
        Tick,
    }
}

/// Sends pings to one node, on command or on a timer.
pub struct Pinger {
    pub ponger: NodeId,
}

impl Pinger {
    fn send_ping(&self, ctx: &mut Context<Self>, count: u32) {
        let msg = PingMsg {
            timestamp_us: ctx.now(),
            count,
        };
        if send!(ctx, self.ponger, msg) {
            tlm!(ctx, sent += 1);
        }
    }
}

impl Component for Pinger {
    type Event = PingerEvent;
    type Params = PingerParams;
    type Tlm = PingerTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let timer = ctx.timer(|| PingerEvent::Tick);
        let mut next_count = 0u32;

        while let Some(event) = ctx.next().await {
            match event {
                PingerEvent::Cmd(PingerCmd::Start) => {
                    let interval = Duration::from_millis(ctx.params().interval_ms.into());
                    ctx.start(&timer, interval);
                    tlm!(ctx, sent_this_run = 0, running = true);
                }
                PingerEvent::Cmd(PingerCmd::Stop) => {
                    ctx.stop(&timer);
                    tlm!(ctx, running = false);
                }
                PingerEvent::Cmd(PingerCmd::Send { count }) => {
                    self.send_ping(&mut ctx, count);
                }
                PingerEvent::IntervalChanged => {
                    if ctx.tlm.running {
                        let interval = Duration::from_millis(ctx.params().interval_ms.into());
                        ctx.start(&timer, interval);
                    }
                }
                PingerEvent::Pong(pong) => {
                    next_count = pong.count.wrapping_add(1);
                    // Both times are from this side's clock. A pong to a ping from before a restart counts as 0.
                    let round_trip = ctx.now().saturating_sub(pong.ping_timestamp_us);
                    tlm!(
                        ctx,
                        received += 1,
                        last_pong = pong.count,
                        round_trip_ms = round_trip.as_micros() as f64 / 1000.0,
                    );
                }
                PingerEvent::Tick => {
                    self.send_ping(&mut ctx, next_count);
                    tlm!(ctx, sent_this_run += 1);
                    if ctx.params().max_pings > 0 && ctx.tlm.sent_this_run >= ctx.params().max_pings {
                        ctx.stop(&timer);
                        tlm!(ctx, limit_stops += 1, running = false);
                    }
                }
            }
        }
    }
}
