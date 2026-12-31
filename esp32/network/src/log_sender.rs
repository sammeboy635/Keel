use std::collections::VecDeque;
use std::io;
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::Duration;

use keel_core::prelude::*;
use keel_esp32::watch::{self, Watch};
use keel_secure::channel::random;

use crate::WifiUp;

/// How long the reader may be stuck, before the log goes on without it.
const PATIENCE: Duration = Duration::from_secs(2);
/// Lines kept for whoever connects later.
const KEPT: usize = 100;

events! {
    pub enum LogSenderEvent {
        Line(Msg<LogPacket>) from all,
        Online(WifiUp) from bus,
        Connected(Reader),
        /// The listener failed.
        Stopped,
        /// Shows the reader that the chip is still there. Several fit in `watch::SILENCE`.
        Alive every 5 s,
    }
}

/// Someone with the key who is reading the log.
pub struct Reader {
    stream: TcpStream,
    watch: Watch,
}

impl Reader {
    fn send(&mut self, number: u32, text: &str) -> io::Result<()> {
        self.watch.send_line(&mut self.stream, number, text)
    }
}

/// Sends the log to one reader at a time, the last to connect.
pub struct LogSender {
    pub key: String,
}

impl Component for LogSender {
    type Event = LogSenderEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let mut listening = None;
        let mut reader: Option<Reader> = None;
        let mut kept: VecDeque<(u32, String)> = VecDeque::new();
        let mut count = 0;
        while let Some(event) = ctx.next().await {
            // A reader that can't be reached is dropped without a word: a log line about it would
            // come back here.
            match event {
                LogSenderEvent::Line(line) => {
                    let (time, severity) = (line.at.as_secs_f64(), line.severity);
                    let text = format!("{time:.3} {severity} {}: {}", line.source, line.message);
                    count += 1;
                    reader = reader.and_then(|mut r| r.send(count, &text).is_ok().then_some(r));
                    if kept.len() == KEPT {
                        kept.pop_front();
                    }
                    kept.push_back((count, text));
                }
                LogSenderEvent::Alive => {
                    reader = reader.and_then(|mut r| r.send(count, "").is_ok().then_some(r));
                }
                LogSenderEvent::Connected(mut new) => {
                    let sent = kept.iter().try_for_each(|(number, text)| new.send(*number, text));
                    if sent.is_ok() {
                        reader = Some(new);
                    }
                }
                LogSenderEvent::Online(_) if listening.is_none() => match self.listen() {
                    Ok(accept) => {
                        listening = Some(board::with_thread_name(c"log_readers", || {
                            ctx.source(accept, LogSenderEvent::Stopped)
                        }));
                    }
                    Err(error) => log!(ctx, WARN, "Can't listen: {error}"),
                },
                LogSenderEvent::Online(_) => {}
                LogSenderEvent::Stopped => listening = None,
            }
        }
    }
}

impl LogSender {
    /// What waits for the next reader. It checks the key on its own thread, so that someone without
    /// it can't hold up the log.
    fn listen(&self) -> io::Result<impl FnMut() -> io::Result<LogSenderEvent> + Send + 'static> {
        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, watch::PORT))?;
        let key = self.key.clone();
        // The Wi-Fi is on by now, which makes it random.
        let random = || random().map_err(io::Error::other);
        let boot: String = random()?[..8].iter().map(|byte| format!("{byte:02x}")).collect();
        Ok(move || loop {
            let (mut stream, _) = listener.accept()?;
            let timeouts = stream
                .set_read_timeout(Some(PATIENCE))
                .and_then(|()| stream.set_write_timeout(Some(PATIENCE)));
            if timeouts.is_err() {
                continue;
            }
            if let Ok(watch) = Watch::accept(&mut stream, &key, random()?, &boot) {
                return Ok(LogSenderEvent::Connected(Reader { stream, watch }));
            }
        })
    }
}
