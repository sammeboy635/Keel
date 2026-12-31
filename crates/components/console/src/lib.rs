//! A console for programs built with keel: it prints the log, and runs lines such as
//! `param set imu.baud 9600`, sent by any component as a `ConsoleLine`. A `Terminal` sends those that are
//! typed.

mod console;
mod screen;
mod terminal;
mod typist;

pub use console::{Console, ConsoleCmd, ConsoleEvent, ConsoleParams, BUILT_IN, COMPLETE};
pub use terminal::{Terminal, TerminalEvent};
pub use typist::{run, Answer, ConsoleAnswer, ConsoleLine, Typed, Typist};
