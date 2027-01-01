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
use keel_link::Link;
use keel_secure::Secure;
use keel_stream::{Compress, Tcp};
use network::{Secrets, Updater, Wifi};
use results::Results;

nodes! {
    CONSOLE,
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
    // Becomes part of the program when it's built.
    let secrets = Secrets::read(include_str!("../../secrets.txt")).expect("filled in");
    let peripherals = Peripherals::take().expect("taken only here");
    let settings = EspDefaultNvsPartition::take().expect("taken only here");
    let wifi = Wifi {
        modem: peripherals.modem,
        settings,
        name: secrets.wifi_name,
        password: secrets.wifi_password,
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
    let console_port = Tcp {
        to: CONSOLE_LINK,
        layers: vec![
            Box::new(Compress::new()),
            Box::new(Secure::new(secrets.update_key.clone())),
        ],
    }
    .with(|params| params.listen = network::CONSOLE_PORT.into());
    let lines = measure();
    name_threads(c"keel-hub");
    // One more than the default, because sending the log can block one for up to 2 seconds.
    let mut system = System::new(Clock::os()).threads(3);
    // Those that run the components. They start with the first one.
    name_threads(c"keel-worker");

    // Those that listen to everything come first, so they don't miss anything.
    // Prints the log over USB. It keeps no old lines, to save memory.
    system.spawn("console", CONSOLE, Console { keep: 0 });
    system.spawn("updater", UPDATER, Updater { key: secrets.update_key });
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
