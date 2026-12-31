//! Measures how long messages between components take on the chip, and how many events a busy one can
//! handle: `cargo run --bin latency`. Takes about half a minute.
//!
//! Only then it joins the network, because that would slow down what's measured. It logs the results, and
//! waits for the next program or a `restart`, which measures again. From the folder above:
//!
//! - `cargo run -p keel-esp32 -- --bin latency --to 192.168.1.50` puts it on a board that has an updater,
//!   and shows the results
//! - `cargo run -p keel-esp32 -- --bin ping-pong --to 192.168.1.50` replaces it again

mod busy;
mod results;
mod trips;

use std::thread;
use std::time::Duration;

use board::name_threads;
use esp_idf_svc::hal::peripherals::Peripherals;
use esp_idf_svc::hal::reset;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys;
use keel_console::{Console, ConsoleAnswer, ConsoleLine};
use keel_core::prelude::*;
use keel_link::{forward, Link};
use keel_secure::{SecureTcp, Side};
use network::{LogSender, Updater, Wifi};
use results::Results;

// From `esp32/secrets.txt`, when the program is built.
const WIFI_NAME: &str = env!("WIFI_NAME");
const WIFI_PASSWORD: &str = env!("WIFI_PASSWORD");
/// Whoever has this can update the program, read its log and use its console.
const UPDATE_KEY: &str = env!("UPDATE_KEY");

nodes! {
    CONSOLE,
    LOG_SENDER,
    UPDATER,
    CONSOLE_LINK,
    CONSOLE_PORT,
    RESULTS,
    WIFI,
}

fn main() {
    // Must come first, or parts of ESP-IDF that Rust needs can be left out.
    sys::link_patches();
    network::prepare();
    let peripherals = Peripherals::take().expect("taken only here");
    let settings = EspDefaultNvsPartition::take().expect("taken only here");
    let wifi = Wifi {
        modem: peripherals.modem,
        settings,
        name: WIFI_NAME,
        password: WIFI_PASSWORD,
    };
    // Lets `--console` on a computer type into this console.
    let console_link = Link {
        port: CONSOLE_PORT,
        forward: vec![forward::<ConsoleLine>(), forward::<ConsoleAnswer>().from(CONSOLE)],
    };
    let console_port = SecureTcp {
        to: CONSOLE_LINK,
        key: UPDATE_KEY.to_string(),
        side: Side::Listen { port: network::CONSOLE_PORT },
    };
    let lines = measure();
    name_threads(c"keel-hub");
    // One more than the default, because sending the log can block one for up to 2 seconds.
    let mut system = System::new(Clock::os()).threads(3);
    // Those that run the components. They start with the first one.
    name_threads(c"keel-worker");

    // Those that listen to everything come first, so they don't miss anything.
    // Prints the log over USB. It keeps no old lines, to save memory.
    system.spawn("console", CONSOLE, Console { keep: 0 });
    system.spawn("log_sender", LOG_SENDER, LogSender { key: UPDATE_KEY });
    system.spawn("updater", UPDATER, Updater { key: UPDATE_KEY });
    system.spawn("console_link", CONSOLE_LINK, console_link);
    system.spawn("console_port", CONSOLE_PORT, console_port);
    system.spawn("results", RESULTS, Results { lines });
    // After those that wait for it, so that they hear when it's up.
    system.spawn("wifi", WIFI, wifi);

    // Until an update has been saved, or someone restarts it from the console.
    system.wait();
    // For the last answer, which says that it's stopping, to get out.
    thread::sleep(Duration::from_millis(200));
    system.shutdown();
    reset::restart();
}

/// Everything, one after another, as lines to show.
fn measure() -> Vec<String> {
    println!("Measuring, which takes about half a minute");
    let us = Duration::from_micros;
    vec![
        trips::HEADER.to_string(),
        trips::report("plain channels, no keel", trips::through_channels()),
        trips::report("keel, nobody hears the log", trips::alone()),
        trips::report("keel, log heard, not printed", trips::with_log(false)),
        trips::report("keel, log printed", trips::with_log(true)),
        trips::report("keel, behind 2 busy components", trips::behind_busy()),
        trips::report("printing one line", trips::print_one_line()),
        busy::HEADER.to_string(),
        busy::report("no work", busy::measure(us(0))),
        busy::report("100 us of work each", busy::measure(us(100))),
        busy::report("1 ms of work each", busy::measure(us(1000))),
    ]
}
