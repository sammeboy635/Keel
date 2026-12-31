//! Builds the programs in `esp32`, and puts them on a board.

use std::fs;
use std::io::{self, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use keel_esp32::upload;
use keel_secure::channel::random;

use crate::PROJECT;

/// The chip erases flash before it answers, which takes a few seconds.
const PATIENCE: Duration = Duration::from_secs(60);

/// Builds a program, puts it on the board over USB, and shows its output.
pub fn run_over_usb(program: &str, for_cargo: &[String]) -> Result<(), String> {
    run(in_project("cargo").args(["run", "--bin", program]).args(for_cargo))
}

/// Builds a program and sends it to `board`, its address or name.
pub fn update(
    board: &str,
    program: &str,
    for_cargo: &[String],
    key: &str,
) -> Result<(), String> {
    run(in_project("cargo").args(["build", "--bin", program]).args(for_cargo))?;

    let is_release = for_cargo.iter().any(|arg| arg == "--release" || arg == "-r");
    let folder = if is_release { "release" } else { "debug" };
    let built = format!("target/xtensa-esp32s3-espidf/{folder}/{program}");
    let image = format!("{built}.bin");
    run(in_project("espflash").args(["save-image", "--chip", "esp32s3", &built, &image]))?;
    let image = fs::read(Path::new(PROJECT).join(image)).map_err(|e| e.to_string())?;

    let mut stream = connect(board)?;
    println!("Sending {program} to {board}");
    let answer = upload::send(&mut stream, key, random()?, &image, |sent| {
        print!("\r{:>3}%", sent * 100 / image.len());
        let _ = io::stdout().flush();
    });
    println!();
    println!("The board says: {}", answer?);
    Ok(())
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

fn connect(board: &str) -> Result<TcpStream, String> {
    let connect = || {
        let address = (board, upload::PORT).to_socket_addrs()?.next().ok_or(io::ErrorKind::NotFound)?;
        let stream = TcpStream::connect_timeout(&address, Duration::from_secs(5))?;
        stream.set_read_timeout(Some(PATIENCE))?;
        stream.set_write_timeout(Some(PATIENCE))?;
        Ok(stream)
    };
    connect().map_err(|e: io::Error| format!("can't reach {board}: {e}"))
}
