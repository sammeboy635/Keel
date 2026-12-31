use keel_core::prelude::*;
use crate::messages::{PingMsg, PongMsg};

params! {
    pub struct PongerParams {
        step: u32 = 1, 1..=100 => "Increment added to each ping count before replying",
    }
}

telemetry! {
    pub struct PongerTlm {
        active: bool, HI "Replying to pings: {active}" => "Replying to pings",
        replies: u32 => "Pongs sent",
    }
}

commands! {
    pub enum PongerCmd {
        1 Start => "Start replying to pings",
        2 Stop => "Stop replying to pings",
    }
}

events! {
    pub enum PongerEvent {
        Cmd(PongerCmd) to self,
        Ping(Msg<PingMsg>) from bus,
    }
}

/// Answers each ping with a pong to whoever sent it.
pub struct Ponger;

impl Component for Ponger {
    type Event = PongerEvent;
    type Params = PongerParams;
    type Tlm = PongerTlm;

    async fn run(self, mut ctx: Context<Self>) {
        while let Some(event) = ctx.next().await {
            match event {
                PongerEvent::Cmd(PongerCmd::Start) => {
                    tlm!(ctx, active = true);
                }
                PongerEvent::Cmd(PongerCmd::Stop) => {
                    tlm!(ctx, active = false);
                }
                PongerEvent::Ping(ping) => {
                    if !ctx.tlm.active {
                        log!(ctx, LO, "Stopped: ignored node {}", ping.src);
                        continue;
                    }
                    let pong = PongMsg {
                        timestamp_us: ctx.now(),
                        count: ping.count.wrapping_add(ctx.params().step),
                        ping_timestamp_us: ping.timestamp_us,
                    };
                    if send!(ctx, ping.src, pong) {
                        tlm!(ctx, replies += 1);
                    }
                }
            }
        }
    }
}
