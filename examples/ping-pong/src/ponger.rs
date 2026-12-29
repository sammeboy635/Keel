use keel_core::prelude::*;
use crate::messages::{PingMsg, PongMsg};

params! {
    pub struct PongerParams {
        step: u32 = 1, 1..=100 => "Increment added to each ping count before replying",
    }
}

tlm! {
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
        Cmd(PongerCmd),
        Msg(Frame),
    }
}

/// Answers each ping with a pong to whoever sent it.
pub struct Ponger;

impl Component for Ponger {
    type Event = PongerEvent;
    type Params = PongerParams;
    type Tlm = PongerTlm;

    fn run(self, rx: Inbox<Self>, mut ctx: Context<Self>) {
        for event in rx {
            match event {
                PongerEvent::Cmd(PongerCmd::Start) => {
                    ctx.tlm.update(|t| t.active = true);
                }
                PongerEvent::Cmd(PongerCmd::Stop) => {
                    ctx.tlm.update(|t| t.active = false);
                }
                PongerEvent::Msg(frame) => {
                    if !ctx.tlm.active {
                        ctx.log.write(Severity::LO, format!("Stopped: ignored node {}", frame.src));
                        continue;
                    }
                    let Some(ping) = frame.decode::<PingMsg>() else {
                        continue;
                    };
                    let pong = PongMsg {
                        timestamp_us: ctx.now_us(),
                        count: ping.count.wrapping_add(ctx.params().step),
                    };
                    if ctx.bus.send(frame.src, &pong) {
                        ctx.tlm.update(|t| t.replies += 1);
                    }
                }
            }
        }
    }
}
