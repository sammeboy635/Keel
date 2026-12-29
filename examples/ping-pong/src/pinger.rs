use std::time::Duration;

use keel_core::prelude::*;
use crate::messages::{PingMsg, PongMsg};

params! {
    pub struct PingerParams {
        interval_ms: u32 = 1000, 0..=60_000 => "Milliseconds between automatic pings (0 pauses)",
        max_pings: u32 = 0, 0..=1_000_000 => "Stop automatically after this many pings (0 = unlimited)",
    }
}

tlm! {
    pub struct PingerTlm {
        limit_stops: u32, HI "Reached max_pings: {sent_this_run} sent" => "Times max_pings stopped it",
        running: bool, HI "Running: {running}" => "Automatic pinging is on",
        sent: u32, LO "Sent ping #{sent}" => "Pings sent",
        sent_this_run: u32 => "Pings sent since the last start",
        received: u32, LO "Received pong: {last_pong} ({received} total)" => "Pongs received",
        last_pong: u32 => "Count in the latest pong",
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
        Cmd(PingerCmd),
        ParamChanged(&'static str),
        Msg(Frame),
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
            timestamp_us: ctx.now_us(),
            count,
        };
        if ctx.bus.send(self.ponger, &msg) {
            ctx.tlm.update(|t| t.sent += 1);
        }
    }
}

impl Component for Pinger {
    type Event = PingerEvent;
    type Params = PingerParams;
    type Tlm = PingerTlm;

    fn run(self, rx: Inbox<Self>, mut ctx: Context<Self>) {
        let timer = ctx.timer(|| PingerEvent::Tick);
        let mut next_count = 0u32;

        for event in rx {
            match event {
                PingerEvent::Cmd(PingerCmd::Start) => {
                    timer.every(Duration::from_millis(ctx.params().interval_ms.into()));
                    ctx.tlm.update(|t| {
                        t.sent_this_run = 0;
                        t.running = true;
                    });
                }
                PingerEvent::Cmd(PingerCmd::Stop) => {
                    timer.stop();
                    ctx.tlm.update(|t| t.running = false);
                }
                PingerEvent::Cmd(PingerCmd::Send { count }) => {
                    self.send_ping(&mut ctx, count);
                }
                PingerEvent::ParamChanged(name) => {
                    if ctx.tlm.running && name == PingerParams::interval_ms {
                        timer.every(Duration::from_millis(ctx.params().interval_ms.into()));
                    }
                }
                PingerEvent::Msg(frame) => {
                    let Some(pong) = frame.decode::<PongMsg>() else {
                        continue;
                    };
                    next_count = pong.count.wrapping_add(1);
                    ctx.tlm.update(|t| {
                        t.received += 1;
                        t.last_pong = pong.count;
                    });
                }
                PingerEvent::Tick => {
                    // A tick can already be in the inbox when the timer is stopped.
                    if !ctx.tlm.running {
                        continue;
                    }
                    self.send_ping(&mut ctx, next_count);
                    ctx.tlm.update(|t| t.sent_this_run += 1);
                    if ctx.params().max_pings > 0 && ctx.tlm.sent_this_run >= ctx.params().max_pings {
                        timer.stop();
                        ctx.tlm.update(|t| {
                            t.limit_stops += 1;
                            t.running = false;
                        });
                    }
                }
            }
        }
    }
}
