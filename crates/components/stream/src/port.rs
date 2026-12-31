//! A serial port, as the operating system has it.

use std::fs::File;
use std::io::{self, ErrorKind, Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Instant;

use crate::connection::{Device, QUIET};

/// The most bytes to read at once.
const LARGEST_READ: usize = 1024;

/// An open port, for writing to and for changing its speed.
pub struct Port {
    file: File,
}

impl Port {
    /// Opens it with 8 data bits, no parity, 1 stop bit, and no flow control.
    pub fn open(path: &str, baud: u32) -> io::Result<(Self, PortReader)> {
        let port = Self { file: File::options().read(true).write(true).open(path)? };
        port.set_baud(baud)?;
        let reader = PortReader { file: port.file.try_clone()?, path: PathBuf::from(path) };
        Ok((port, reader))
    }

    pub fn set_baud(&self, baud: u32) -> io::Result<()> {
        // `stty` sets up whichever port is its input. The settings last while the port is open.
        let stty = Command::new("stty")
            .arg(baud.to_string())
            .args(["raw", "-echo", "cs8", "-parenb", "-cstopb", "-crtscts", "clocal"])
            // Reads give up after `QUIET`, which is 1 tenth of a second.
            .args(["min", "0", "time", "1"])
            .stdin(Stdio::from(self.file.try_clone()?))
            .output()?;
        if !stty.status.success() {
            let problem = String::from_utf8_lossy(&stty.stderr);
            return Err(io::Error::other(problem.trim().to_string()));
        }
        Ok(())
    }
}

impl Device for Port {
    fn send(&mut self, data: &[u8]) -> io::Result<()> {
        self.file.write_all(data)
    }
}

/// The other end of a `Port`, for a thread of its own.
pub struct PortReader {
    file: File,
    path: PathBuf,
}

impl PortReader {
    /// Waits for the next bytes, at least one. `Interrupted` if none came for a while.
    pub fn read(&mut self) -> io::Result<Vec<u8>> {
        let mut data = vec![0; LARGEST_READ];
        let start = Instant::now();
        let length = self.file.read(&mut data)?;
        if length == 0 {
            // Both a quiet port and one that's gone give 0 bytes, but one that's gone does so at
            // once, or its path is gone too.
            let quiet = start.elapsed() >= QUIET / 2 && self.path.exists();
            return Err(if quiet {
                ErrorKind::Interrupted.into()
            } else {
                io::Error::other("the port is gone")
            });
        }
        data.truncate(length);
        Ok(data)
    }
}
