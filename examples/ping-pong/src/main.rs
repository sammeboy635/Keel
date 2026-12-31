//! Two pingers and a ponger, for five seconds: `cargo run -p keel-ping-pong`.

use std::thread;
use std::time::Duration;

use keel_core::prelude::*;
use keel_ping_pong::pinger::{Pinger, PingerCmd};
use keel_ping_pong::ponger::{Ponger, PongerCmd};

events! {
    enum PrinterEvent {
        Line(LogPacket) from all,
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
                    let LogPacket { timestamp_us, severity, module, message, .. } = line;
                    let time = timestamp_us.as_secs_f64();
                    println!("{time:.3} {severity} {module}: {message}");
                }
            }
        }
    }
}

nodes! {
    PRINTER,
    PONGER,
    NAV_PINGER,
    AUX_PINGER,
}

fn main() {
    let mut system = System::new(Clock::os());

    // First, so it doesn't miss anything.
    system.spawn("printer", PRINTER, Printer);
    system.spawn("ponger", PONGER, Ponger);
    // Two instances of one component. Each only gets the pongs to its own pings.
    system.spawn("nav_pinger", NAV_PINGER, Pinger { ponger: PONGER });
    system.spawn("aux_pinger", AUX_PINGER, Pinger { ponger: PONGER });

    system.send(PONGER, PongerCmd::Start);
    system.send(NAV_PINGER, PingerCmd::Start);
    system.send(AUX_PINGER, PingerCmd::Send { count: 100 });

    thread::sleep(Duration::from_secs(5));
    system.shutdown();
}
