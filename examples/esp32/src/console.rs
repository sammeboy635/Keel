//! `--log` and `--console`: a keel program of its own that's linked to the board, prints the board's log,
//! and can have a terminal for the board's console.

use keel_console::{Console, ConsoleAnswer, ConsoleLine, Terminal};
use keel_core::prelude::*;
use keel_esp32::CONSOLE_PORT;
use keel_link::Link;
use keel_secure::Secure;
use keel_stream::{Compress, Tcp};

nodes! {
    CONSOLE,
    TERMINAL,
    LINK,
    BOARD_PORT,
}

/// Shows the board's log until Ctrl+C.
pub fn show_log(board: &str, key: String) {
    let system = linked_to(board, key, Severity::DIAG);
    system.wait();
    system.shutdown();
}

/// Runs what's typed on the board, until `quit`.
pub fn run_console(board: &str, key: String) {
    println!("'quit' leaves the board running, and 'restart' restarts it. Only lines from HI up are shown.");
    let mut system = linked_to(board, key, Severity::HI);
    system.spawn("terminal", TERMINAL, Terminal { prompt: "keel", console: LINK });
    system.wait();
    system.shutdown();
}

/// A program that prints its own log and the board's, from `level` up.
fn linked_to(board: &str, key: String, level: Severity) -> System {
    let console = Console { keep: 0 }.with(|params| params.level = level);
    let link = Link {
        port: BOARD_PORT,
        send: vec![
            subscribe::<ConsoleLine>().from(TERMINAL),
        ],
        receive: vec![ConsoleAnswer::SCHEMA, LogPacket::SCHEMA],
    };
    let board_port = Tcp {
        to: LINK,
        // The same as on the board.
        layers: vec![Box::new(Compress::new()), Box::new(Secure::new(key))],
    }
    .with(|params| params.address = format!("{board}:{CONSOLE_PORT}"));

    let mut system = System::new(Clock::os());
    system.spawn("console", CONSOLE, console);
    system.spawn("link", LINK, link);
    system.spawn("board_port", BOARD_PORT, board_port);
    system
}
