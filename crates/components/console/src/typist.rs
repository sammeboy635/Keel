use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use keel_core::bus::Bus;
use keel_core::error::Rejected;
use keel_core::prelude::*;

/// How long to wait for an answer.
const TIMEOUT: Duration = Duration::from_secs(5);

messages! {
    /// A line for the console to run, as if typed in its terminal. The `ConsoleAnswer` has the same number.
    130 ConsoleLine { 1 number: u32, 2 line: String }
    /// What came of a line, sent to whoever sent it. If it didn't work, `text` says why.
    131 ConsoleAnswer { 1 number: u32, 2 worked: bool, 3 text: String }
}

/// The answer to a line. It can be empty.
pub type Answer = Result<String, Rejected>;

/// A line that a thread of some component typed, and is waiting for the answer to. Made by `run`.
pub struct Typed {
    line: String,
    reply: Sender<Answer>,
}

/// Has `give` pass a line to the component that this thread belongs to, and waits for the answer. That
/// component gives it to its `Typist`.
///
/// Not for a component itself, which shouldn't wait: send a `ConsoleLine` there.
pub fn run(line: &str, give: impl FnOnce(Typed)) -> Answer {
    let (typed, answer) = typed(line.to_string());
    give(typed);
    wait(&answer)
}

/// A line, and where its answer arrives.
pub(crate) fn typed(line: String) -> (Typed, Receiver<Answer>) {
    let (reply, answer) = mpsc::channel();
    (Typed { line, reply }, answer)
}

pub(crate) fn wait(answer: &Receiver<Answer>) -> Answer {
    answer.recv_timeout(TIMEOUT).unwrap_or_else(|error| {
        let text = match error {
            RecvTimeoutError::Timeout => "No answer yet, but it may still happen",
            RecvTimeoutError::Disconnected => "Not running",
        };
        Err(Rejected(text.to_string()))
    })
}

/// Types lines into a console for the threads of one component, and remembers who waits for which answer.
/// The component lists `Typed(Typed)` and `Answered(ConsoleAnswer) to self`, and passes on both.
pub struct Typist {
    console: NodeId,
    last: u32,
    waiting: Vec<(u32, Sender<Answer>)>,
}

impl Typist {
    /// For the console with this ID.
    pub fn new(console: NodeId) -> Self {
        Self { console, last: 0, waiting: Vec::new() }
    }

    /// Sends a line to the console.
    pub fn send(&mut self, typed: Typed, bus: &Bus) {
        self.last = self.last.wrapping_add(1);
        self.waiting.push((self.last, typed.reply));
        bus.send(self.console, &ConsoleLine { number: self.last, line: typed.line });
    }

    /// Passes an answer on to the thread that waits for it.
    pub fn answered(&mut self, ConsoleAnswer { number, worked, text }: ConsoleAnswer) {
        let Some(n) = self.waiting.iter().position(|(waiting, _)| *waiting == number) else { return };
        let answer = if worked { Ok(text) } else { Err(Rejected(text)) };
        // It may have given up.
        let _ = self.waiting.remove(n).1.send(answer);
    }
}
