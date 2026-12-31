//! Puts a program on an ESP32-S3:
//!
//! - `cargo run -p keel-esp32 -- --bin ping-pong`, or without `--bin`: over USB, and shows its output
//! - `cargo run -p keel-esp32 -- --bin ping-pong --to 192.168.1.50`: over the network, to a board
//!   that already runs a program with an updater, and shows its log
//! - `cargo run -p keel-esp32 -- --log 192.168.1.50`: only shows the log
//! - `cargo run -p keel-esp32 -- --console 192.168.1.50`: runs what you type on the board, such as
//!   `param list`, and shows its more important log lines
//!
//! This part runs on your computer. The programs for the chip are in `esp32`, a workspace of its
//! own because it needs another compiler, so this runs `cargo` there and passes on its arguments.

use std::env;
use std::fs;
use std::io::{self, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::process::{self, Command};
use std::thread;
use std::time::Duration;

use keel_console::{Console, ConsoleAnswer, ConsoleLine, Terminal};
use keel_core::prelude::*;
use keel_esp32::secrets::Secrets;
use keel_esp32::watch::{self, Watch};
use keel_esp32::{upload, CONSOLE_PORT};
use keel_link::{forward, Link};
use keel_secure::channel::random;
use keel_secure::{SecureTcp, Side};

const PROJECT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../esp32");
const DEFAULT_PROGRAM: &str = "ping-pong";
/// The chip erases flash before it answers, which takes a few seconds.
const PATIENCE: Duration = Duration::from_secs(60);
/// Between attempts to reach the log of a board that's restarting.
const PAUSE: Duration = Duration::from_secs(1);
const PROMPT: &str = "keel";

nodes! {
    CONSOLE,
    TERMINAL,
    LINK,
    BOARD_PORT,
}

fn main() {
    let mut args: Vec<String> = env::args().skip(1).collect();
    if let Err(error) = start(&mut args) {
        eprintln!("error: {error}");
        process::exit(1);
    }
}

fn start(args: &mut Vec<String>) -> Result<(), String> {
    if let Some(board) = take_option(args, "--log")? {
        return match args.first() {
            Some(other) => Err(format!("{other} doesn't work with --log")),
            None => show_log(&board, &secrets()?.update_key, Screen::Log),
        };
    }
    if let Some(board) = take_option(args, "--console")? {
        return match args.first() {
            Some(other) => Err(format!("{other} doesn't work with --console")),
            None => console(&board, secrets()?.update_key),
        };
    }
    if let Some(board) = take_option(args, "--to")? {
        let key = secrets()?.update_key;
        update(&board, args, &key)?;
        return show_log(&board, &key, Screen::Log);
    }
    run(in_project("cargo").arg("run").args(args))
}

fn secrets() -> Result<Secrets, String> {
    Secrets::read(&Path::new(PROJECT).join("secrets.txt"))
}

/// Removes `--name value` from `args`.
fn take_option(args: &mut Vec<String>, name: &str) -> Result<Option<String>, String> {
    let Some(at) = args.iter().position(|arg| arg == name) else { return Ok(None) };
    if at + 1 == args.len() {
        return Err(format!("{name} needs a value"));
    }
    args.remove(at);
    Ok(Some(args.remove(at)))
}

fn in_project(program: &str) -> Command {
    let mut command = Command::new(program);
    // Set by the cargo that started this, for its own compiler.
    for name in ["RUSTUP_TOOLCHAIN", "DYLD_FALLBACK_LIBRARY_PATH", "LD_LIBRARY_PATH"] {
        command.env_remove(name);
    }
    command.current_dir(PROJECT);
    command
}

fn run(command: &mut Command) -> Result<(), String> {
    let status = command.status().map_err(|e| format!("can't start {command:?}: {e}"))?;
    status.success().then_some(()).ok_or(format!("{} failed", command.get_program().display()))
}

/// Builds a program and sends it to `board`, its address or name.
fn update(board: &str, args: &mut Vec<String>, key: &str) -> Result<(), String> {
    let program = take_option(args, "--bin")?.unwrap_or(DEFAULT_PROGRAM.to_string());
    if let Some(other) = args.first() {
        return Err(format!("{other} doesn't work with --to"));
    }
    run(in_project("cargo").args(["build", "--bin", &program]))?;

    let built = format!("target/xtensa-esp32s3-espidf/debug/{program}");
    let image = format!("{built}.bin");
    run(in_project("espflash").args(["save-image", "--chip", "esp32s3", &built, &image]))?;
    let image = fs::read(Path::new(PROJECT).join(image)).map_err(|e| e.to_string())?;

    let mut stream = connect(board, upload::PORT, PATIENCE)?;
    println!("Sending {program} to {board}");
    let answer = upload::send(&mut stream, key, random()?, &image, |sent| {
        print!("\r{:>3}%", sent * 100 / image.len());
        let _ = io::stdout().flush();
    });
    println!();
    println!("The board says: {}", answer?);
    Ok(())
}

/// Runs what's typed on the board, until `quit`: a program of its own, whose terminal is linked to the
/// board's console.
fn console(board: &str, key: String) -> Result<(), String> {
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

/// What the terminal is used for.
#[derive(Clone, Copy, PartialEq)]
enum Screen {
    Log,
    /// Someone is typing, so only the more important lines are shown.
    Console,
}

impl Screen {
    fn show(self, text: &str) {
        match self {
            Screen::Log => println!("{text}"),
            Screen::Console => {
                // Replaces the prompt, and puts it below.
                println!("\r\x1b[K{text}");
                self.prompt();
            }
        }
    }

    fn prompt(self) {
        print!("{PROMPT}> ");
        let _ = io::stdout().flush();
    }

    /// Whether to show a line of the log, `TIME SEVERITY MODULE: MESSAGE`.
    fn wants(self, line: &str) -> bool {
        self == Screen::Log || !matches!(line.split(' ').nth(1), Some("DIAG" | "LO"))
    }
}

/// Shows the log until Ctrl+C, also after the board restarts.
fn show_log(board: &str, key: &str, screen: Screen) -> Result<(), String> {
    // Which start of the board the last line was from, and its number.
    let mut last = None;
    let mut problem = String::new();
    loop {
        let random = random()?;
        let started = connect(board, watch::PORT, watch::SILENCE).and_then(|mut stream| {
            let watch = Watch::start(&mut stream, key, random)?;
            Ok((stream, watch))
        });
        match started {
            Ok((mut stream, mut watch)) => {
                screen.show(&format!("--- log of {board} ---"));
                problem.clear();
                while let Ok(line) = watch.next_line(&mut stream) {
                    let Some((number, text)) = line else { continue };
                    let seen = matches!(&last, Some((boot, n)) if *boot == watch.boot && *n >= number);
                    if !seen {
                        if screen.wants(&text) {
                            screen.show(&text);
                        }
                        last = Some((watch.boot.clone(), number));
                    }
                }
                screen.show("--- connection lost, trying again ---");
            }
            // Once, not each time.
            Err(error) if error != problem => {
                screen.show(&format!("--- {error}, trying again ---"));
                problem = error;
            }
            Err(_) => {}
        }
        thread::sleep(PAUSE);
    }
}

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
