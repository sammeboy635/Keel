use std::io;
use std::sync::mpsc::Receiver;
use std::thread;

use keel_core::prelude::*;

use crate::screen;
use crate::typist::{typed, wait, Answer, ConsoleAnswer, Typed, Typist};

events! {
    pub enum TerminalEvent {
        /// Someone typed a line.
        Typed(Typed),
        Answered(ConsoleAnswer) from Terminal.console,
        /// The terminal can't be read any more.
        Stopped,
    }
}

/// Reads lines from the terminal, and has a console run them. `quit`, or the end of the input, stops this
/// program.
///
/// The console can be in another program too, if a link forwards `ConsoleLine` there and `ConsoleAnswer`
/// back. Then `quit` leaves that one running, and `restart` stops it.
pub struct Terminal {
    /// Goes before each line.
    pub prompt: &'static str,
    /// The console, or the link to it.
    pub console: NodeId,
}

impl Component for Terminal {
    type Event = TerminalEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let _terminal = ctx.source(read_lines(self.prompt), TerminalEvent::Stopped);
        let mut typist = Typist::new(self.console);

        while let Some(event) = ctx.next().await {
            match event {
                TerminalEvent::Typed(typed) => typist.send(typed, &ctx.bus),
                TerminalEvent::Answered(answer) => typist.answered(answer),
                TerminalEvent::Stopped => ctx.quit(),
            }
        }
    }
}

/// Waits for the next line typed in the terminal each time it's called, after printing the answer
/// to the last one.
fn read_lines(prompt: &'static str) -> impl FnMut() -> io::Result<TerminalEvent> {
    println!("{prompt} ready. Type 'help' for commands.");
    let mut asked: Option<Receiver<Answer>> = None;
    let mut is_stopping = false;
    move || {
        // Don't ask for another line.
        if is_stopping {
            loop {
                thread::park();
            }
        }
        if let Some(answer) = asked.take() {
            match wait(&answer) {
                Ok(text) if text.is_empty() => {}
                Ok(text) => screen::print(&text),
                Err(error) => screen::print(&error.to_string()),
            }
        }
        screen::show_prompt(prompt);
        let mut line = String::new();
        let size = io::stdin().read_line(&mut line);
        screen::hide_prompt();
        let is_end = size? == 0;
        let line = line.trim();
        if is_end || matches!(line, "quit" | "exit") {
            is_stopping = true;
            return Ok(TerminalEvent::Stopped);
        }
        let (typed, answer) = typed(line.to_string());
        asked = Some(answer);
        Ok(TerminalEvent::Typed(typed))
    }
}
