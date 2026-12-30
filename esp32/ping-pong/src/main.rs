//! `examples/ping-pong` on an ESP32-S3: `cargo run --bin ping-pong`. Runs until it's updated.

use std::thread;
use std::time::Duration;

use board::Board;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::sys;
use keel_core::prelude::*;
use keel_ping_pong::pinger::{Pinger, PingerCmd, PingerEvent};
use keel_ping_pong::ponger::{Ponger, PongerCmd, PongerEvent};

events! {
    enum PrinterEvent {
        Line(LogPacket) from log,
    }
}

/// Prints the log to the serial port, because keel itself prints nothing.
struct Printer;

impl Component for Printer {
    type Event = PrinterEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, _ctx: Context<Self>) {
        while let Some(event) = rx.next().await {
            match event {
                PrinterEvent::Line(line) => {
                    let LogPacket { timestamp_us, severity, module, message, .. } = line.message;
                    println!("{timestamp_us} {severity} {module}: {message}");
                }
            }
        }
    }
}

const PRINTER: NodeId = 0;
const PONGER: NodeId = 1;
const NAV_PINGER: NodeId = 2;
const AUX_PINGER: NodeId = 3;
const BOARD: NodeId = 4;

fn main() {
    // Must come first, or parts of ESP-IDF that Rust needs can be left out.
    sys::link_patches();
    let peripherals = Peripherals::take().expect("taken only here");
    let free_before = free_bytes();
    let mut system = System::new(Clock::os());

    // First, so it doesn't miss anything.
    system.spawn("printer", PRINTER, Printer);
    network::spawn(&mut system, peripherals.modem);
    system.spawn("board", BOARD, Board);
    let ponger = system.spawn("ponger", PONGER, Ponger);
    // Two instances of one component. Each only gets the pongs to its own pings.
    let nav = system.spawn("nav_pinger", NAV_PINGER, Pinger { ponger: PONGER });
    let aux = system.spawn("aux_pinger", AUX_PINGER, Pinger { ponger: PONGER });

    ponger.send(PongerEvent::Cmd(PongerCmd::Start));
    nav.send(PingerEvent::Cmd(PingerCmd::Start));
    aux.send(PingerEvent::Cmd(PingerCmd::Send { count: 100 }));

    thread::sleep(Duration::from_secs(5));
    println!("Free memory: {free_before} bytes before keel started, {} while it runs", free_bytes());
    network::run(system);
}

fn free_bytes() -> u32 {
    // SAFETY: it only reads a count, and can be called at any time.
    unsafe { sys::esp_get_free_heap_size() }
}
