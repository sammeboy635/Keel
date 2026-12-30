//! Joins a Wi-Fi network, and lets the program be replaced, its log be read and its console be used
//! over it.
//!
//! ```ignore
//! let peripherals = Peripherals::take().unwrap();
//! let settings = EspDefaultNvsPartition::take().unwrap();
//! network::spawn(&mut system, peripherals.modem, settings);
//! // Spawn the rest.
//! network::run(system);
//! ```
//!
//! An update goes in the half of the flash that isn't running. The new program then has to get
//! back on the network, or the chip returns to the old one. That also happens at the next restart
//! if the new one has no updater.

mod console_server;
mod log_sender;
mod updater;
mod wifi;

use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::hal::reset;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys;
use keel_console::Console;
use keel_core::prelude::*;
use keel_esp32::Random;

pub use console_server::ConsoleServer;
pub use log_sender::LogSender;
pub use updater::Updater;
pub use wifi::{Wifi, WifiUp};

/// Node IDs, high enough to stay out of the way.
const UPDATER: NodeId = 100;
const WIFI: NodeId = 101;
const LOG_SENDER: NodeId = 102;
const CONSOLE: NodeId = 103;
const CONSOLE_SERVER: NodeId = 104;

/// Starts `console`, `console_server`, `log_sender`, `updater` and `wifi`, or none of them if the
/// program was built without `esp32/secrets.txt`.
pub fn spawn(system: &mut System, modem: Modem<'static>, settings: EspDefaultNvsPartition) {
    let secrets = (option_env!("WIFI_NAME"), option_env!("WIFI_PASSWORD"), option_env!("UPDATE_KEY"));
    let (Some(name), Some(password), Some(key)) = secrets else {
        println!("Built without secrets.txt, so it can only be updated over USB");
        return;
    };
    // It keeps no old lines, to save memory. The log itself is sent as it happens.
    let console = system.spawn("console", CONSOLE, Console { prompt: None, keep: 0 });
    // The program prints its own log.
    let _ = keel_console::run(&console, "param set console.print off");
    // `wifi` is last, so that the others hear when it's up.
    system.spawn("log_sender", LOG_SENDER, LogSender { key });
    system.spawn("updater", UPDATER, Updater { key });
    system.spawn("console_server", CONSOLE_SERVER, ConsoleServer { key, console });
    system.spawn("wifi", WIFI, Wifi { modem, settings, name, password });
}

/// Runs until a component calls `Context::quit`, as the updater does after an update. Then stops
/// every component and restarts the chip.
pub fn run(system: System) -> ! {
    system.wait();
    system.shutdown();
    reset::restart()
}

fn random() -> Random {
    let mut random = Random::default();
    // SAFETY: it writes exactly that many bytes. They are truly random while the Wi-Fi is on.
    unsafe { sys::esp_fill_random(random.as_mut_ptr().cast(), random.len()) };
    random
}
