use std::io::{self, Read};
use std::net::{Ipv4Addr, Shutdown, TcpListener, TcpStream};
use std::time::Duration;

use esp_idf_svc::ota::{EspOta, SlotState};
use esp_idf_svc::sys::EspError;
use keel_core::prelude::*;
use keel_esp32::upload::{self, Offer};
use keel_secure::channel::{random, reply};

use crate::WifiUp;

/// How long the sender may be silent. Nobody else can send an update until then.
const PATIENCE: Duration = Duration::from_secs(10);

/// More than fits in flash, so nobody can keep sending forever.
const LONGEST: u64 = 4 << 20;

events! {
    pub enum UpdaterEvent {
        Online(WifiUp),
        /// Someone with the key is sending a program of this many bytes.
        Receiving(usize),
        /// A new program was saved, or why it wasn't.
        Received(Result<(), String>),
        /// The listener failed.
        Stopped,
        /// A new program that isn't on the network by now can't be replaced over it.
        GiveUp after 60 s,
    }
}

/// Replaces the program with one that's sent to it by someone who has the key.
pub struct Updater {
    pub key: String,
}

impl Component for Updater {
    type Event = UpdaterEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let mut listening = None;
        while let Some(event) = ctx.next().await {
            match event {
                UpdaterEvent::Online(_) if listening.is_none() => match listen() {
                    Ok(listener) => {
                        log!(ctx, HI, "Ready for updates on port {}", upload::PORT);
                        keep_program(&ctx);
                        let uploads = Uploads { listener, key: self.key.clone(), updater: ctx.address() };
                        let receive = move || uploads.next().map(UpdaterEvent::Received);
                        listening = Some(board::with_thread_name(c"uploads", || {
                            ctx.source(receive, UpdaterEvent::Stopped)
                        }));
                    }
                    Err(error) => log!(ctx, WARN, "Can't listen: {error}"),
                },
                UpdaterEvent::Online(_) => {}
                UpdaterEvent::Receiving(bytes) => log!(ctx, HI, "Receiving {bytes} bytes"),
                UpdaterEvent::Received(Ok(())) => {
                    log!(ctx, HI, "Update saved, restarting");
                    ctx.quit();
                }
                UpdaterEvent::Received(Err(error)) => log!(ctx, WARN, "No update: {error}"),
                UpdaterEvent::Stopped => listening = None,
                UpdaterEvent::GiveUp => go_back_if_new(&ctx),
            }
        }
    }
}

/// Keeps the running program, if it's an update that hasn't been kept yet.
fn keep_program(ctx: &Context<Updater>) {
    let kept = EspOta::new().and_then(|mut ota| {
        let new = is_unconfirmed(&ota);
        if new {
            ota.mark_running_slot_valid()?;
        }
        Ok(new)
    });
    match kept {
        Ok(true) => log!(ctx, HI, "The new program works, so it stays"),
        Ok(false) => {}
        Err(error) => log!(ctx, WARN, "Can't keep the new program: {error}"),
    }
}

/// Restarts into the old program, if the running one is an update that hasn't been kept.
fn go_back_if_new(ctx: &Context<Updater>) {
    let mut ota = match EspOta::new() {
        Ok(ota) => ota,
        // Someone is sending another program right now.
        Err(error) => return log!(ctx, WARN, "Can't check the program: {error}"),
    };
    if is_unconfirmed(&ota) {
        log!(ctx, WARN, "Not on the network, so going back to the old program");
        let error = ota.mark_running_slot_invalid_and_reboot();
        log!(ctx, WARN, "Can't go back: {error}");
    }
}

/// Receives programs, one at a time. It waits for the network a lot, so it runs as a source.
struct Uploads {
    listener: TcpListener,
    key: String,
    updater: Address<UpdaterEvent>,
}

impl Uploads {
    /// Waits for someone to connect, and says how their upload went. Fails if the listener does.
    fn next(&self) -> io::Result<Result<(), String>> {
        let (mut stream, _) = self.listener.accept()?;
        let result = self.receive(&mut stream);
        match &result {
            Ok(()) => answer(&mut stream, Ok("saved, restarting into it")),
            Err(error) => answer(&mut stream, Err(error)),
        }
        Ok(result)
    }

    /// Saves the program that `stream` sends, and makes it the next to start.
    fn receive(&self, stream: &mut TcpStream) -> Result<(), String> {
        stream.set_read_timeout(Some(PATIENCE)).map_err(|e| e.to_string())?;
        stream.set_write_timeout(Some(PATIENCE)).map_err(|e| e.to_string())?;
        let offer = Offer::read(stream, &self.key, random()?)?;
        self.updater.send(UpdaterEvent::Receiving(offer.size));

        // Erases that much, and fails if it doesn't fit.
        let flash = |error: EspError| format!("flash: {error}");
        let mut ota = EspOta::new().map_err(flash)?;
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
