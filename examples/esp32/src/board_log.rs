use std::net::TcpStream;
use std::thread;
use std::time::Duration;

use keel_console::COMPLETE;
use keel_core::prelude::*;
use keel_esp32::watch::{self, Watch};
use keel_secure::channel::random;

use crate::connect;

/// Between attempts to reach a board that's restarting.
const PAUSE: Duration = Duration::from_secs(1);

events! {
    pub enum BoardLogEvent {
        /// A line of the log, `TIME SEVERITY MODULE: MESSAGE`.
        Line(String),
        Connected,
        /// The connection was lost, or can't be made, and why.
        Lost(String),
        /// Never happens, because the thread that reads keeps trying.
        Stopped,
    }
}

/// Adds a board's log to this program's own, also after the board restarts.
pub struct BoardLog {
    pub board: String,
    pub key: String,
}

impl Component for BoardLog {
    type Event = BoardLogEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let mut reader = Reader {
            board: self.board,
            key: self.key,
            open: None,
            last: None,
            problem: String::new(),
            pause: Duration::ZERO,
        };
        let _source = ctx.source(move || Ok(reader.next()), BoardLogEvent::Stopped);

        while let Some(event) = ctx.next().await {
            match event {
                BoardLogEvent::Line(line) => {
                    let severity = line.split(' ').nth(1).and_then(Severity::parse);
                    ctx.bus.log_as(COMPLETE, severity.unwrap_or(Severity::HI), line);
                }
                BoardLogEvent::Connected => log!(ctx, HI, "Connected"),
                BoardLogEvent::Lost(why) => log!(ctx, WARN, "{why}, trying again"),
                BoardLogEvent::Stopped => {}
            }
        }
    }
}

/// Reads the log on a thread of its own, and connects again when that's needed.
struct Reader {
    board: String,
    key: String,
    open: Option<(TcpStream, Watch)>,
    /// Which start of the board the last line was from, and its number. The board sends its old lines
    /// again after each connection.
    last: Option<(String, u32)>,
    /// Why it couldn't connect, to say so once and not each time.
    problem: String,
    /// Before it connects. None the first time.
    pause: Duration,
}

impl Reader {
    /// Waits for the next line, or for a change of the connection.
    fn next(&mut self) -> BoardLogEvent {
        loop {
            let Some((stream, watch)) = &mut self.open else {
                thread::sleep(self.pause);
                self.pause = PAUSE;
                match self.connect() {
                    Ok(open) => {
                        self.open = Some(open);
                        self.problem.clear();
                        return BoardLogEvent::Connected;
                    }
                    Err(problem) if problem != self.problem => {
                        self.problem.clone_from(&problem);
                        return BoardLogEvent::Lost(problem);
                    }
                    Err(_) => continue,
                }
            };
            match watch.next_line(stream) {
                Ok(Some((number, text))) => {
                    let boot = &watch.boot;
                    let is_old = self.last.as_ref().is_some_and(|(b, n)| b == boot && *n >= number);
                    if !is_old {
                        self.last = Some((boot.clone(), number));
                        return BoardLogEvent::Line(text);
                    }
                }
                // Only shows that the board is still there.
                Ok(None) => {}
                Err(_) => {
                    self.open = None;
                    return BoardLogEvent::Lost("Connection lost".to_string());
                }
            }
        }
    }

    fn connect(&self) -> Result<(TcpStream, Watch), String> {
        let mut stream = connect(&self.board, watch::PORT, watch::SILENCE)?;
        let watch = Watch::start(&mut stream, &self.key, random()?)?;
        Ok((stream, watch))
    }
}
