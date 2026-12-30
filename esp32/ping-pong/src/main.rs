//! `examples/ping-pong` on an ESP32-S3: `cargo run --bin ping-pong`. Runs until it's updated.

use std::thread;
use std::time::Duration;

use board::{name_threads, Board};
use display::{Display, ScreenPins};
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys;
use flash::Flash;
use keel_core::prelude::*;
use keel_ping_pong::pinger::{Pinger, PingerCmd, PingerEvent};
use keel_ping_pong::ponger::{Ponger, PongerCmd, PongerEvent};
use keel_saver::Saver;
use lora::{AmplifierPins, HeltecV4, Lora, LoraPing};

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
const BOARD: NodeId = 4;
const LORA: NodeId = 5;
const LORA_PING: NodeId = 6;
const DISPLAY: NodeId = 7;
const SAVER: NodeId = 8;

fn main() {
    // Must come first, or parts of ESP-IDF that Rust needs can be left out.
    sys::link_patches();
    let peripherals = Peripherals::take().expect("taken only here");
    // The part of the flash for settings. Params are kept there, and what Wi-Fi remembers.
    let settings = EspDefaultNvsPartition::take().expect("taken only here");
    let free_before = free_bytes();
    name_threads(c"keel-hub");
    // One more than the default, because sending the log can block one for up to 2 seconds.
    let mut system = System::new(Clock::os()).threads(3);
    // Those that run the components. They start with the first one.
    name_threads(c"keel-worker");

    // First, so it doesn't miss anything.
    system.spawn("printer", PRINTER, Printer);
    system.spawn("saver", SAVER, Saver { store: Flash { partition: settings.clone() } });
    let pins = peripherals.pins;
    let screen = ScreenPins {
        i2c: peripherals.i2c0,
        data: pins.gpio17,
        clock: pins.gpio18,
        reset: pins.gpio21,
        power: pins.gpio36,
    };
    // `display show 2 lora.rssi_dbm` changes one while it runs.
    let lines = [
        "wifi.address",
        "lora_ping.heard",
        "lora_ping.answered",
        "lora_ping.lost_percent",
        "lora_ping.round_trip_ms",
        "lora_ping.rssi_here_dbm",
    ];
    system.spawn("display", DISPLAY, Display { pins: screen, lines });
    network::spawn(&mut system, peripherals.modem, settings);
    system.spawn("board", BOARD, Board);
    let radio = HeltecV4 {
        spi: peripherals.spi2,
        clock: pins.gpio9,
        to_radio: pins.gpio10,
        from_radio: pins.gpio11,
        select: pins.gpio8,
        reset: pins.gpio12,
        busy: pins.gpio13,
        dio1: pins.gpio14,
        amplifier: AmplifierPins {
            power: pins.gpio7,
            enable: pins.gpio2,
            gc1109_transmit: pins.gpio46,
            kct8103l_transmit: pins.gpio5,
        },
    };
    // Only listens until something tells it to send.
    system.spawn("lora", LORA, Lora { board: radio });
    system.spawn("lora_ping", LORA_PING, LoraPing { lora: LORA });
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
