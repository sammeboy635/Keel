//! Two pingers and a ponger, for five seconds: `cargo run -p keel-ping-pong`.

use std::thread;
use std::time::Duration;

use keel_core::prelude::*;
use keel_ping_pong::pinger::{Pinger, PingerCmd, PingerEvent};
use keel_ping_pong::ponger::{Ponger, PongerCmd, PongerEvent};

events! {
    enum PrinterEvent {
        Line(LogPacket) from log,
    }
}

/// Prints the log, because keel itself prints nothing.
struct Printer;

impl Component for Printer {
    type Event = PrinterEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        while let Some(event) = ctx.next().await {
            match event {
                PrinterEvent::Line(line) => {
                    let LogPacket { timestamp_us, severity, module, message, .. } = line.message;
                    let time = timestamp_us.as_secs_f64();
                    println!("{time:.3} {severity} {module}: {message}");
                }
            }
        }
    }
}

const PRINTER: NodeId = 0;
const PONGER: NodeId = 1;
const NAV_PINGER: NodeId = 2;
const AUX_PINGER: NodeId = 3;

fn main() {
    let mut system = System::new(Clock::os());

    // First, so it doesn't miss anything.
    system.spawn("printer", PRINTER, Printer);
    let ponger = system.spawn("ponger", PONGER, Ponger);
    // Two instances of one component. Each only gets the pongs to its own pings.
    let nav = system.spawn("nav_pinger", NAV_PINGER, Pinger { ponger: PONGER });
    let aux = system.spawn("aux_pinger", AUX_PINGER, Pinger { ponger: PONGER });

    ponger.send(PongerEvent::Cmd(PongerCmd::Start));
    nav.send(PingerEvent::Cmd(PingerCmd::Start));
    aux.send(PingerEvent::Cmd(PingerCmd::Send { count: 100 }));

    thread::sleep(Duration::from_secs(5));
    system.shutdown();
}
