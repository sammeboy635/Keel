//! Shared by the tests of several crates: a console to type lines into.

use keel_console::{Answer, Console, ConsoleEvent};
use keel_core::prelude::*;

pub struct Operator(Address<ConsoleEvent>);

impl Operator {
    /// Spawns the console, on a node ID that no test uses. It doesn't read the terminal.
    pub fn spawn(system: &mut System) -> Self {
        Self(system.spawn("console", 99, Console { prompt: None, keep: 1000 }))
    }

    pub fn console(&self) -> Address<ConsoleEvent> {
        self.0.clone()
    }

    fn type_line(&self, line: &str) -> Answer {
        keel_console::run(line, |typed| {
            self.0.send(ConsoleEvent::Typed(typed));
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
