//! Joins a Wi-Fi network, and lets the program be replaced and its log be read over it.
//!
//! A program spawns [`Updater`], [`LogSender`] and then [`Wifi`], which
//! comes last so that the others hear when it's up. `Updater` quits after an update, so the program
//! has to restart the chip once `System::wait` returns.
//!
//! An update goes in the half of the flash that isn't running. The new program then has to get
//! back on the network, or the chip returns to the old one. That also happens at the next restart
//! if the new one has no updater.

mod log_sender;
mod updater;
mod wifi;

use esp_idf_svc::sys;

pub use keel_esp32::secrets::Secrets;
pub use keel_esp32::CONSOLE_PORT;
pub use log_sender::LogSender;
pub use updater::Updater;
pub use wifi::{Wifi, WifiUp};

/// Call it before anything uses the network, or that crashes the chip. It doesn't have to be connected yet.
pub fn prepare() {
    // SAFETY: it can be called at any time, and more than once.
    sys::esp!(unsafe { sys::esp_netif_init() }).expect("enough memory when starting");
}
