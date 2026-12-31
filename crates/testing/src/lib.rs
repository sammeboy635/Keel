//! Shared by the tests of several crates: a console to type lines into.

use keel_console::{Answer, Console, ConsoleAnswer, Typed, Typist};
use keel_core::prelude::*;

/// Node IDs that no test uses.
const TYPING: NodeId = 98;
const CONSOLE: NodeId = 99;

events! {
    pub enum TypingEvent {
        Typed(Typed),
        Answered(ConsoleAnswer) to self,
    }
}

/// Types the test's lines into the console.
struct Typing;

impl Component for Typing {
    type Event = TypingEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let mut typist = Typist::new(CONSOLE);
        while let Some(event) = ctx.next().await {
            match event {
                TypingEvent::Typed(typed) => typist.send(typed, &ctx.bus),
                TypingEvent::Answered(answer) => typist.answered(answer),
            }
        }
    }
}

pub struct Operator(Address<TypingEvent>);

impl Operator {
    /// Spawns the console, and what types into it.
    pub fn spawn(system: &mut System) -> Self {
        system.spawn("console", CONSOLE, Console { keep: 1000 });
        Self(system.spawn("typing", TYPING, Typing))
    }

    fn type_line(&self, line: &str) -> Answer {
        keel_console::run(line, |typed| {
            self.0.send(TypingEvent::Typed(typed));
        })
    }

    /// Runs a line that should work, and returns its answer.
    pub fn run(&self, line: &str) -> String {
        self.type_line(line).unwrap_or_else(|e| panic!("{line}: {e}"))
    }

    /// Runs a line that should be refused, and returns why.
    pub fn refused(&self, line: &str) -> String {
        self.type_line(line).expect_err(line).to_string()
    }

    /// What the param is now.
    pub fn param(&self, path: &str) -> String {
        let answer = self.run(&format!("param get {path}"));
        answer.split(' ').nth(2).unwrap().to_string()
    }

    /// The last 100 log lines and messages of one instance.
    pub fn show(&self, instance: &str) -> Vec<String> {
        let answer = self.run(&format!("console show {instance} 100"));
        answer.lines().map(str::to_string).collect()
    }
}
