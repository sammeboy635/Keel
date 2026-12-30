//! `examples/ping-pong` on an ESP32-S3: `cargo run --bin ping-pong`. Runs until it's updated.

use std::thread;
use std::time::Duration;

use board::{name_threads, Board};
use display::{Display, ScreenPins};
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::hal::reset;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys;
use flash::Flash;
use keel_console::Console;
use keel_core::prelude::*;
use keel_ping_pong::pinger::Pinger;
use keel_ping_pong::ponger::Ponger;
use keel_saver::Saver;
use lora::{AmplifierPins, HeltecV4, Lora, LoraPing};
use network::{ConsoleServer, LogSender, Updater, Wifi};

// From `esp32/secrets.txt`, when the program is built.
const WIFI_NAME: &str = env!("WIFI_NAME");
const WIFI_PASSWORD: &str = env!("WIFI_PASSWORD");
/// Whoever has this can update the program, read its log and use its console.
const UPDATE_KEY: &str = env!("UPDATE_KEY");

const PONGER: NodeId = 1;
const NAV_PINGER: NodeId = 2;
const AUX_PINGER: NodeId = 3;
const BOARD: NodeId = 4;
const LORA: NodeId = 5;
const LORA_PING: NodeId = 6;
const DISPLAY: NodeId = 7;
const SAVER: NodeId = 8;
const CONSOLE: NodeId = 9;
const LOG_SENDER: NodeId = 10;
const UPDATER: NodeId = 11;
const CONSOLE_SERVER: NodeId = 12;
const WIFI: NodeId = 13;

fn main() {
    // Must come first, or parts of ESP-IDF that Rust needs can be left out.
    sys::link_patches();
    let peripherals = Peripherals::take().expect("taken only here");
    // The part of the flash for settings. Params are kept there, and what Wi-Fi remembers.
    let settings = EspDefaultNvsPartition::take().expect("taken only here");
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
    let lora = Lora { board: radio }.with(|params| {
        // The same on both boards, and allowed where you are.
        params.frequency_khz = 915_000;
        params.spreading_factor = 7;
        params.power_dbm = 14;
    });
    let wifi = Wifi {
        modem: peripherals.modem,
        settings: settings.clone(),
        name: WIFI_NAME,
        password: WIFI_PASSWORD,
    };
    let free_before = free_bytes();
    name_threads(c"keel-hub");
    // One more than the default, because sending the log can block one for up to 2 seconds.
    let mut system = System::new(Clock::os()).threads(3);
    // Those that run the components. They start with the first one.
    name_threads(c"keel-worker");

    // Those that listen to everything come first, so they don't miss anything.
    // Prints the log over USB. It keeps no old lines, to save memory.
    let console = system.spawn("console", CONSOLE, Console { prompt: None, keep: 0 });
    system.spawn("saver", SAVER, Saver { store: Flash { partition: settings } });
    system.spawn("display", DISPLAY, Display { pins: screen, lines });
    system.spawn("log_sender", LOG_SENDER, LogSender { key: UPDATE_KEY });
    system.spawn("updater", UPDATER, Updater { key: UPDATE_KEY });
    system.spawn("console_server", CONSOLE_SERVER, ConsoleServer { key: UPDATE_KEY, console });
    // After those three, so that they hear when it's up.
    system.spawn("wifi", WIFI, wifi);
    system.spawn("board", BOARD, Board);
    // Off until `param set lora.enabled on`, and then it only listens until something tells it to send.
    system.spawn("lora", LORA, lora);
    system.spawn("lora_ping", LORA_PING, LoraPing { lora: LORA });
    // These three do nothing until they're started from the console.
    system.spawn("ponger", PONGER, Ponger);
    // Two instances of one component. Each only gets the pongs to its own pings.
    system.spawn("nav_pinger", NAV_PINGER, Pinger { ponger: PONGER });
    system.spawn("aux_pinger", AUX_PINGER, Pinger { ponger: PONGER });

    thread::sleep(Duration::from_secs(5));
    println!("Free memory: {free_before} bytes before keel started, {} while it runs", free_bytes());

    // Until an update has been saved, or someone restarts it from the console.
    system.wait();
    system.shutdown();
    reset::restart();
}

fn free_bytes() -> u32 {
    // SAFETY: it only reads a count, and can be called at any time.
    unsafe { sys::esp_get_free_heap_size() }
}
