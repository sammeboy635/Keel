//! `--console`: a keel program of its own, whose terminal is linked to the board's console.

use keel_console::{Console, ConsoleAnswer, ConsoleLine, Terminal};
use keel_core::prelude::*;
use keel_esp32::CONSOLE_PORT;
use keel_link::{forward, Link};
use keel_secure::{SecureTcp, Side};

use crate::board_log::BoardLog;

nodes! {
    CONSOLE,
    TERMINAL,
    LINK,
    BOARD_PORT,
    BOARD_LOG,
}

/// Runs what's typed on the board, until `quit`.
pub fn run_console(board: &str, key: String) -> Result<(), String> {
    let side = Side::Connect { address: format!("{board}:{CONSOLE_PORT}") };
    let link = Link {
        port: BOARD_PORT,
        forward: vec![forward::<ConsoleLine>().from(TERMINAL), forward::<ConsoleAnswer>()],
    };
    // Prints both this program's own log and the board's.
    let console = Console { keep: 0 }.with(|params| params.level = Severity::HI);
    let board_log = BoardLog { board: board.to_string(), key: key.clone() };
    println!("'quit' leaves the board running, and 'restart' restarts it. Only lines from HI up are shown.");

    let mut system = System::new(Clock::os());
    system.spawn("console", CONSOLE, console);
    system.spawn("terminal", TERMINAL, Terminal { prompt: "keel", console: LINK });
    system.spawn("link", LINK, link);
    system.spawn("board_port", BOARD_PORT, SecureTcp { to: LINK, key, side });
    system.spawn("board_log", BOARD_LOG, board_log);

    system.wait();
    system.shutdown();
    Ok(())
}
