//! Puts a program on an ESP32-S3:
//!
//! - `cargo run -p keel-esp32 -- --bin ping-pong`: over USB, and shows its output
//! - `cargo run -p keel-esp32 -- --bin ping-pong --to 192.168.1.50`: over the network, to a board
//!   that already runs a program with an updater, and shows its log
//! - `cargo run -p keel-esp32 -- --log 192.168.1.50`: only shows the log
//! - `cargo run -p keel-esp32 -- --console 192.168.1.50`: runs what you type on the board, such as
//!   `param list`, and shows its more important log lines
//!
//! What follows another `--` is for the `cargo` that builds the program: `--bin ping-pong -- --release`.
//!
//! This part runs on your computer. The programs for the chip are in `esp32`, a workspace of its
//! own because it needs another compiler, so this runs `cargo` there.

mod console;
mod log;
mod program;

use std::env;
use std::fs;
use std::io;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::process;
use std::time::Duration;

use keel_core::commands::{commands, read_args};
use keel_esp32::secrets::Secrets;

use crate::console::run_console;
use crate::log::{show_log, Screen};

const PROJECT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../esp32");
/// For `--to`, instead of an address.
const USB: &str = "usb";

commands! {
    enum ToolCmd {
        1 Bin { program: String, to: String = USB.to_string() } => "Put a program on a board over USB, or to its address, and show its output",
        2 Log { board: String } => "Show a board's log",
        3 Console { board: String } => "Run what you type on a board",
    }
}

fn main() {
    if let Err(error) = start(env::args().skip(1).collect()) {
        eprintln!("error: {error}");
        process::exit(1);
    }
}

fn start(args: Vec<String>) -> Result<(), String> {
    let end = args.iter().position(|arg| arg == "--").unwrap_or(args.len());
    let for_cargo = args.get(end + 1..).unwrap_or_default();
    let command = read_args(&args[..end]).map_err(|error| error.to_string())?;
    let key = update_key()?;
    match command {
        ToolCmd::Bin { program, to } if to == USB => program::run_over_usb(&program, for_cargo),
        ToolCmd::Bin { program, to } => {
            program::update(&to, &program, for_cargo, &key)?;
            show_log(&to, &key, Screen::Log)
        }
        ToolCmd::Log { board } => show_log(&board, &key, Screen::Log),
        ToolCmd::Console { board } => run_console(&board, key),
    }
}

/// Also finds out now if something is wrong with the file, not when the program starts on the board.
fn update_key() -> Result<String, String> {
    let text = fs::read_to_string(Path::new(PROJECT).join("secrets.txt")).map_err(|error| {
        format!("can't read secrets.txt: {error}. Fill in a copy of esp32/secrets.example.txt")
    })?;
    let secrets = Secrets::read(&text).map_err(|error| format!("in secrets.txt:\n{error}"))?;
    Ok(secrets.update_key)
}

/// Connects to one of the board's ports. `patience` is how long the board may be silent.
fn connect(board: &str, port: u16, patience: Duration) -> Result<TcpStream, String> {
    let connect = || {
        let address = (board, port).to_socket_addrs()?.next().ok_or(io::ErrorKind::NotFound)?;
        let stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))?;
        stream.set_read_timeout(Some(patience))?;
        stream.set_write_timeout(Some(patience))?;
        Ok(stream)
    };
    connect().map_err(|e: io::Error| format!("can't reach {board}: {e}"))
}
