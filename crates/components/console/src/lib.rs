//! A console for programs built with keel: it prints the log, and runs lines such as
//! `param set imu.baud 9600`, typed in the terminal or sent by anything else that calls `run`.

mod console;

pub use console::{run, Answer, Console, ConsoleCmd, ConsoleEvent, ConsoleParams, BUILT_IN};
