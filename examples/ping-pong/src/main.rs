//! Two pingers and a ponger, for five seconds: `cargo run -p keel-ping-pong`.

use std::thread;
use std::time::Duration;

use keel_core::prelude::*;
use keel_ping_pong::pinger::{Pinger, PingerCmd, PingerEvent};
use keel_ping_pong::ponger::{Ponger, PongerCmd, PongerEvent};

events! {
    enum PrinterEvent {
        Cmd(PrinterCmd),
        Recorded(Recorded),
    }
}

commands! {
    enum PrinterCmd {
        1 Stop => "Stop printing",
    }
}

/// Prints the log, because keel itself prints nothing.
struct Printer;

impl Component for Printer {
    type Event = PrinterEvent;
    type Params = ();
    type Tlm = ();

    fn run(self, rx: Inbox<Self>, _ctx: Context<Self>) {
        for event in rx {
            match event {
                PrinterEvent::Cmd(PrinterCmd::Stop) => return,
                PrinterEvent::Recorded(item) => {
                    if let (To::Log, Ok(line)) = (item.to, LogPacket::decode(&item.payload)) {
                        let seconds = line.timestamp_us as f64 / 1e6;
                        println!("{seconds:.3} {} {}: {}", line.severity, line.module, line.message);
                    }
                }
            }
        }
    }
}

fn main() {
    let mut system = System::new(Clock::os());
    // First, so it doesn't miss anything.
    system.spawn("printer", 0, Printer);
    let ponger = system.spawn("ponger", 1, Ponger);
    // Two instances of one component. Each only gets the pongs to its own pings.
    let nav = system.spawn("nav_pinger", 2, Pinger { ponger: ponger.id });
    let aux = system.spawn("aux_pinger", 3, Pinger { ponger: ponger.id });

    ponger.send(PongerEvent::Cmd(PongerCmd::Start));
    nav.send(PingerEvent::Cmd(PingerCmd::Start));
    aux.send(PingerEvent::Cmd(PingerCmd::Send { count: 100 }));
    thread::sleep(Duration::from_secs(5));
    system.shutdown();
}
