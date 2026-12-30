//! Joins a Wi-Fi network, and lets the program be replaced, its log be read and its console be used
//! over it.
//!
//! A program spawns [`Updater`], [`LogSender`], [`ConsoleServer`] and then [`Wifi`], which
//! comes last so that the others hear when it's up. `Updater` quits after an update, so the program
//! has to restart the chip once `System::wait` returns.
//!
//! An update goes in the half of the flash that isn't running. The new program then has to get
//! back on the network, or the chip returns to the old one. That also happens at the next restart
//! if the new one has no updater.

mod console_server;
mod log_sender;
mod updater;
mod wifi;

use esp_idf_svc::sys;
use keel_esp32::Random;

pub use console_server::ConsoleServer;
pub use log_sender::LogSender;
pub use updater::Updater;
pub use wifi::{Wifi, WifiUp};

fn random() -> Random {
    let mut random = Random::default();
    // SAFETY: it writes exactly that many bytes. They are truly random while the Wi-Fi is on.
    unsafe { sys::esp_fill_random(random.as_mut_ptr().cast(), random.len()) };
    random
}
