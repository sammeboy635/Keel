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
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::process::{self, Command};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use keel_esp32::remote::{self, Remote};
use keel_esp32::secrets::Secrets;
use keel_esp32::watch::{self, Watch};
use keel_esp32::{upload, Random};

const PROJECT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../esp32");
const DEFAULT_PROGRAM: &str = "ping-pong";
/// The chip erases flash before it answers, which takes a few seconds.
const PATIENCE: Duration = Duration::from_secs(60);
/// Between attempts to reach the log of a board that's restarting.
const PAUSE: Duration = Duration::from_secs(1);
/// Between empty lines that show the board's console that you're still there.
const ALIVE: Duration = Duration::from_secs(5);
const PROMPT: &str = "keel> ";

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

/// Runs what's typed on the board, until `quit`.
fn console(board: &str, key: String) -> Result<(), String> {
    let mut session = Some(open_console(board, &key)?);
    println!("Connected to {board}. 'help' lists what it knows. Only lines from HI up are shown.");
    println!("'quit' leaves it running, and 'restart' restarts it.");
    let typed = typed_lines();
    let (log_of, log_key) = (board.to_string(), key.clone());
    thread::spawn(move || show_log(&log_of, &log_key, Screen::Console));
    Screen::Console.prompt();
    loop {
        let line = match typed.recv_timeout(ALIVE) {
            Ok(line) => Some(line.trim().to_string()),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let command = match line.as_deref() {
            Some("quit" | "exit") => break,
            // What stops a program on the board also restarts it.
            Some("restart") => "quit",
            Some(command) => command,
            None => "",
        };
        let connected = session.take().map_or_else(|| open_console(board, &key), Ok);
        let answer = connected.and_then(|(mut stream, mut remote)| {
            let answer = remote.ask(&mut stream, command)?;
            session = Some((stream, remote));
            Ok(answer)
        });
        if line.is_none() {
            continue;
        }
        match answer {
            Ok(Ok(text)) if text.is_empty() => {}
            Ok(Ok(text) | Err(text)) => println!("{text}"),
            // It can be gone before it has answered.
            Err(_) if command == "quit" => println!("Restarting"),
            Err(error) => println!("{error}. If it was connected, that may have run anyway"),
        }
        Screen::Console.prompt();
    }
    println!();
    Ok(())
}

fn open_console(board: &str, key: &str) -> Result<(TcpStream, Remote), String> {
    let random = random()?;
    let mut stream = connect(board, remote::PORT, remote::SILENCE)?;
    let remote = Remote::start(&mut stream, key, random)?;
    Ok((stream, remote))
}

/// Reads the terminal on a thread of its own, until it ends.
fn typed_lines() -> Receiver<String> {
    let (typed, lines) = mpsc::channel();
    thread::spawn(move || {
        for line in io::stdin().lines().map_while(Result::ok) {
            if typed.send(line).is_err() {
                break;
            }
        }
    });
    lines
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
        print!("{PROMPT}");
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

fn random() -> Result<Random, String> {
    let mut random = Random::default();
    let read = File::open("/dev/urandom").and_then(|mut file| file.read_exact(&mut random));
    read.map_err(|e| format!("no random numbers: {e}"))?;
    Ok(random)
}
