//! A console for programs built with keel: it prints the log, and runs lines such as
//! `param set imu.baud 9600`, typed in the terminal or sent by any component as a `ConsoleLine`.

mod console;
mod typist;

pub use console::{Console, ConsoleCmd, ConsoleEvent, ConsoleParams, BUILT_IN};
pub use typist::{run, Answer, ConsoleAnswer, ConsoleLine, Typed, Typist};
