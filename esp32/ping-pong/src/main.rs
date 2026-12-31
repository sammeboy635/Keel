//! `examples/ping-pong` on an ESP32-S3: `cargo run --bin ping-pong`. Runs until it's updated.
//!
//! With a second board that runs this too, they also play it over the radio. Both need an antenna! In the
//! console, `param set lora_port.enabled on` on both, `ponger start` on one, and `radio_pinger start` on
//! the other.

use std::thread;
use std::time::Duration;

use board::{name_threads, Board};
use display::{Display, ScreenPins};
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::hal::reset;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys;
use flash::Flash;
use keel_console::{Console, ConsoleAnswer, ConsoleLine};
use keel_core::prelude::*;
use keel_link::Link;
use keel_ping_pong::messages::{PingMsg, PongMsg};
use keel_ping_pong::pinger::Pinger;
use keel_ping_pong::ponger::Ponger;
use keel_saver::Saver;
use keel_secure::{SecureTcp, Side};
use lora::{AmplifierPins, HeltecV4, Lora};
use network::{Secrets, Updater, Wifi};

nodes! {
    PONGER,
    NAV_PINGER,
    RADIO_PINGER,
    BOARD,
    LORA_PORT,
    RADIO_LINK,
    DISPLAY,
    SAVER,
    CONSOLE,
    UPDATER,
    CONSOLE_LINK,
    CONSOLE_PORT,
    WIFI,
}

fn main() {
    // Must come first, or parts of ESP-IDF that Rust needs can be left out.
    sys::link_patches();
    network::prepare();
    // Becomes part of the program when it's built.
    let secrets = Secrets::read(include_str!("../../secrets.txt")).expect("filled in");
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
    // `display show 2 lora_port.rssi_dbm` changes one while it runs.
    let lines = [
        "wifi.address",
        "radio_pinger.sent",
        "radio_pinger.received",
        "radio_pinger.round_trip_ms",
        "ponger.replies",
        "lora_port.rssi_dbm",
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
    let lora_port = Lora { board: radio, to: RADIO_LINK }.with(|params| {
        // The same on both boards, and allowed where you are.
        params.frequency_khz = 915_000;
        params.spreading_factor = 7;
        params.power_dbm = 14;
    });
    // Both ways of the game, so that either board can start it.
    let radio_link = Link {
        port: LORA_PORT,
        send: vec![
            subscribe::<PingMsg>().from(RADIO_PINGER),
            subscribe::<PongMsg>().from(PONGER),
        ],
        receive: vec![PingMsg::SCHEMA, PongMsg::SCHEMA],
    };
    // Lets `--console` on a computer type into this console, and shows it the log.
    let console_link = Link {
        port: CONSOLE_PORT,
        send: vec![
            subscribe::<ConsoleAnswer>().from(CONSOLE),
            subscribe::<LogPacket>(),
        ],
        receive: vec![ConsoleLine::SCHEMA],
    };
    let console_port = SecureTcp {
        to: CONSOLE_LINK,
        key: secrets.update_key.clone(),
        side: Side::Listen { port: network::CONSOLE_PORT },
    };
    let wifi = Wifi {
        modem: peripherals.modem,
        settings: settings.clone(),
        name: secrets.wifi_name,
        password: secrets.wifi_password,
    };
    let free_before = free_bytes();
    name_threads(c"keel-hub");
    // One more than the default, because sending the log can block one for up to 2 seconds.
    let mut system = System::new(Clock::os()).threads(3);
    // Those that run the components. They start with the first one.
    name_threads(c"keel-worker");

    // Those that listen to everything come first, so they don't miss anything.
    // Prints the log over USB. It keeps no old lines, to save memory.
    system.spawn("console", CONSOLE, Console { keep: 0 });
    system.spawn("saver", SAVER, Saver { store: Flash { partition: settings } });
    system.spawn("display", DISPLAY, Display { pins: screen, lines });
    system.spawn("updater", UPDATER, Updater { key: secrets.update_key });
    system.spawn("console_link", CONSOLE_LINK, console_link);
    system.spawn("console_port", CONSOLE_PORT, console_port);
    // After those that wait for it, so that they hear when it's up.
    system.spawn("wifi", WIFI, wifi);
    system.spawn("board", BOARD, Board);
    // Before its port, so that it hears when that's open.
    system.spawn("radio_link", RADIO_LINK, radio_link);
    // Off until `param set lora_port.enabled on`, and then it only listens until something tells it to send.
    system.spawn("lora_port", LORA_PORT, lora_port);
    // These three do nothing until they're started from the console.
    system.spawn("ponger", PONGER, Ponger);
    system.spawn("nav_pinger", NAV_PINGER, Pinger { ponger: PONGER });
    // The same, but its pings go to the link, and so to the other board's ponger.
    system.spawn("radio_pinger", RADIO_PINGER, Pinger { ponger: RADIO_LINK });

    thread::sleep(Duration::from_secs(5));
    println!("Free memory: {free_before} bytes before keel started, {} while it runs", free_bytes());

    // Until an update has been saved, or someone restarts it from the console.
    system.wait();
    // For the last answer, which says that it's stopping, to get out.
    thread::sleep(Duration::from_millis(200));
    system.shutdown();
    reset::restart();
}

fn free_bytes() -> u32 {
    // SAFETY: it only reads a count, and can be called at any time.
    unsafe { sys::esp_get_free_heap_size() }
}
