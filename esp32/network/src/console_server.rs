use std::io;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::Duration;

use keel_console::{ConsoleAnswer, Typed, Typist};
use keel_core::prelude::*;
use keel_esp32::remote::{self, Remote};

use crate::{random, WifiUp};

/// How long to wait for proof of the key.
const PATIENCE: Duration = Duration::from_secs(2);

events! {
    pub enum ConsoleServerEvent {
        Online(WifiUp) from bus,
        /// Someone with the key typed a line.
        Typed(Typed),
        Answered(ConsoleAnswer) to self,
        /// The listener failed.
        Stopped,
    }
}

/// Lets someone with the key type lines into the console. One at a time: the next waits until the
/// first leaves, or has been silent for `remote::SILENCE`.
pub struct ConsoleServer {
    pub key: &'static str,
    pub console: NodeId,
}

impl Component for ConsoleServer {
    type Event = ConsoleServerEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let mut listening = None;
        let mut typist = Typist::new(self.console);
        while let Some(event) = ctx.next().await {
            match event {
                ConsoleServerEvent::Online(_) if listening.is_none() => {
                    match TcpListener::bind((Ipv4Addr::UNSPECIFIED, remote::PORT)) {
                        Ok(listener) => {
                            let (key, own) = (self.key, ctx.address());
                            // An answer can take a while, so all of it happens on that thread. It
                            // only returns if the listener fails.
                            let serve = move || loop {
                                let (stream, _) = listener.accept()?;
                                // Someone without the key, or who left. The next can try.
                                let _ = answer_lines(stream, key, &own);
                            };
                            board::name_threads(c"console_server");
                            listening = Some(ctx.source(serve, ConsoleServerEvent::Stopped));
                        }
                        Err(error) => log!(ctx, WARN, "Can't listen: {error}"),
                    }
                }
                ConsoleServerEvent::Online(_) => {}
                ConsoleServerEvent::Typed(typed) => typist.send(typed, &ctx.bus),
                ConsoleServerEvent::Answered(answer) => typist.answered(answer),
                ConsoleServerEvent::Stopped => listening = None,
            }
        }
    }
}

/// Runs the lines from `stream` until it ends.
fn answer_lines(
    mut stream: TcpStream,
    key: &str,
    own: &Address<ConsoleServerEvent>,
) -> Result<(), String> {
    let text = |error: io::Error| error.to_string();
    stream.set_read_timeout(Some(PATIENCE)).map_err(text)?;
    stream.set_write_timeout(Some(PATIENCE)).map_err(text)?;
    let mut remote = Remote::accept(&mut stream, key, random())?;
    stream.set_read_timeout(Some(remote::SILENCE)).map_err(text)?;
    stream.set_write_timeout(Some(remote::SILENCE)).map_err(text)?;
    loop {
        let line = remote.next_line(&mut stream)?;
        let give = |typed| {
            own.send(ConsoleServerEvent::Typed(typed));
        };
        let answer = keel_console::run(&line, give).map_err(|refused| refused.to_string());
        remote.answer(&mut stream, &answer).map_err(text)?;
    }
}
