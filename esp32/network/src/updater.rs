use std::io::{self, Read};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::time::Duration;

use esp_idf_svc::ota::{EspOta, SlotState};
use esp_idf_svc::sys::EspError;
use keel_core::prelude::*;
use keel_esp32::reply;
use keel_esp32::upload::{self, Offer};

use crate::{random, WifiUp};

/// How long the sender may be silent. Nobody else can send an update until then.
const PATIENCE: Duration = Duration::from_secs(10);

/// More than fits in flash, so nobody can keep sending forever.
const LONGEST: u64 = 4 << 20;

events! {
    pub enum UpdaterEvent {
        Online(WifiUp) from bus,
        Connected(TcpStream),
        /// The listener failed.
        Stopped,
        /// A new program that isn't on the network by now can't be replaced over it.
        GiveUp after 60 s,
    }
}

/// Replaces the program with one that's sent to it by someone who has the key.
pub struct Updater {
    pub key: &'static str,
}

impl Component for Updater {
    type Event = UpdaterEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, ctx: Context<Self>) {
        let mut ota = match EspOta::new() {
            Ok(ota) => ota,
            Err(error) => return log!(ctx, WARN, "Can't start: {error}"),
        };
        let mut listening = None;
        while let Some(event) = rx.next().await {
            match event {
                UpdaterEvent::Online(_) if listening.is_none() => match listen() {
                    Ok(listener) => {
                        let accept = move || {
                            listener.accept().map(|(stream, _)| UpdaterEvent::Connected(stream))
                        };
                        listening = Some(ctx.source(accept, UpdaterEvent::Stopped));
                        log!(ctx, HI, "Ready for updates on port {}", upload::PORT);
                        if is_unconfirmed(&ota) {
                            match ota.mark_running_slot_valid() {
                                Ok(()) => log!(ctx, HI, "The new program works, so it stays"),
                                Err(error) => log!(ctx, WARN, "Can't keep the new program: {error}"),
                            }
                        }
                    }
                    Err(error) => log!(ctx, WARN, "Can't listen: {error}"),
                },
                UpdaterEvent::Online(_) => {}
                UpdaterEvent::Connected(mut stream) => match self.update(&ctx, &mut ota, &mut stream) {
                    Ok(()) => {
                        answer(&mut stream, Ok("saved, restarting into it"));
                        log!(ctx, HI, "Update saved, restarting");
                        ctx.quit();
                    }
                    Err(error) => {
                        answer(&mut stream, Err(&error));
                        log!(ctx, WARN, "No update: {error}");
                    }
                },
                UpdaterEvent::Stopped => listening = None,
                UpdaterEvent::GiveUp => {
                    if is_unconfirmed(&ota) {
                        log!(ctx, WARN, "Not on the network, so going back to the old program");
                        let error = ota.mark_running_slot_invalid_and_reboot();
                        log!(ctx, WARN, "Can't go back: {error}");
                    }
                }
            }
        }
    }
}

impl Updater {
    /// Saves the program that `stream` sends, and makes it the next to start.
    fn update(
        &self,
        ctx: &Context<Self>,
        ota: &mut EspOta,
        stream: &mut TcpStream,
    ) -> Result<(), String> {
        stream.set_read_timeout(Some(PATIENCE)).map_err(|e| e.to_string())?;
        stream.set_write_timeout(Some(PATIENCE)).map_err(|e| e.to_string())?;
        let offer = Offer::read(stream, self.key, random())?;
        log!(ctx, HI, "Receiving {} bytes", offer.size);

        // Erases that much, and fails if it doesn't fit.
        let flash = |error: EspError| format!("flash: {error}");
        let mut update = ota.initiate_update_with_known_size(offer.size).map_err(flash)?;
        reply(stream, Ok("ready")).map_err(|e| e.to_string())?;
        offer.receive(stream, |part| update.write(part).map_err(flash))?;
        // Also checks that it's a program for this chip.
        update.complete().map_err(flash)
    }
}

/// Gives the last answer, and waits until the sender has it and hangs up. A restart, or hanging up
/// while it's still sending, would lose the answer.
fn answer(stream: &mut TcpStream, answer: Result<&str, &str>) {
    let _ = reply(stream, answer);
    let _ = stream.shutdown(Shutdown::Write);
    let _ = io::copy(&mut stream.take(LONGEST), &mut io::sink());
}

fn listen() -> io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::UNSPECIFIED, upload::PORT))
}

/// Whether this program is an update that hasn't been kept yet.
fn is_unconfirmed(ota: &EspOta) -> bool {
    ota.get_running_slot().is_ok_and(|slot| slot.state == SlotState::Unverified)
}
