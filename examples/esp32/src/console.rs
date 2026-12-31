//! `--console`: a keel program of its own, whose terminal is linked to the board's console.

use std::thread;

use keel_console::{Console, ConsoleAnswer, ConsoleLine, Terminal};
use keel_core::prelude::*;
use keel_esp32::CONSOLE_PORT;
use keel_link::{forward, Link};
use keel_secure::{SecureTcp, Side};

use crate::log::{show_log, Screen};

pub const PROMPT: &str = "keel";

nodes! {
    CONSOLE,
    TERMINAL,
    LINK,
    BOARD_PORT,
}

/// Runs what's typed on the board, until `quit`.
pub fn run_console(board: &str, key: String) -> Result<(), String> {
    let side = Side::Connect { address: format!("{board}:{CONSOLE_PORT}") };
    let link = Link {
        port: BOARD_PORT,
        forward: vec![forward::<ConsoleLine>().from(TERMINAL), forward::<ConsoleAnswer>()],
    };
    let (log_of, log_key) = (board.to_string(), key.clone());
    println!("'quit' leaves the board running, and 'restart' restarts it. Only lines from HI up are shown.");

    let mut system = System::new(Clock::os());
    // Prints this program's own log, which says whether it's connected.
    system.spawn("console", CONSOLE, Console { keep: 0 });
    system.spawn("terminal", TERMINAL, Terminal { prompt: PROMPT, console: LINK });
    system.spawn("link", LINK, link);
    system.spawn("board_port", BOARD_PORT, SecureTcp { to: LINK, key, side });

    thread::spawn(move || show_log(&log_of, &log_key, Screen::Console));
    system.wait();
    system.shutdown();
    Ok(())
}
