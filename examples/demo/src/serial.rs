//! Serial ports: opening and reading them, and `SerialLink`, which keeps one connected.

use std::fmt;
use std::fs::File;
use std::io::{self, Read, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

use keel_core::prelude::*;

/// How often a component should call `SerialLink::check`.
pub const CHECK_EVERY: Duration = Duration::from_secs(1);
/// How long a device can send nothing before it counts as silent.
const SILENCE: Duration = Duration::from_secs(5);

/// A component's connection to a serial device. It opens the port, opens it again if it's
/// unplugged, and notices when the device goes silent.
///
/// The component owns it and tells it what happens; it does nothing by itself.
pub struct SerialLink {
    open: Option<Open>,
    status: Status,
}

struct Open {
    port: File,
    /// Reads the port until it's dropped.
    _source: Source,
    /// When something last arrived, or when it began waiting for that.
    heard_us: Micros,
}

/// What a `SerialLink` is doing.
#[derive(Debug)]
pub enum Status {
    NotConnected,
    CantOpen { port: String, error: io::Error },
    /// The port is open, but nothing has arrived yet.
    Waiting,
    Receiving,
    Silent,
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConnected => write!(f, "not connected"),
            Self::CantOpen { port, error } => write!(f, "can't open {port}: {error}"),
            Self::Waiting => write!(f, "waiting for data"),
            Self::Receiving => write!(f, "receiving"),
            Self::Silent => write!(f, "silent: check the baud rate and what the device is set to send"),
        }
    }
}

impl SerialLink {
    /// Not connected until `check` is called.
    pub fn new() -> Self {
        Self { open: None, status: Status::NotConnected }
    }

    pub fn status(&self) -> &Status {
        &self.status
    }

    /// Call this every `CHECK_EVERY`. Opens the port `path` if it isn't open, unless `path` is
    /// empty, and otherwise checks for silence.
    ///
    /// `start` begins reading the port it's given, with `ctx.source`. Returns whether it just
    /// opened the port.
    pub fn check(
        &mut self,
        path: &str,
        baud: u32,
        now_us: Micros,
        start: impl FnOnce(File) -> Source,
    ) -> bool {
        let was_open = self.is_open();
        if let Some(open) = &self.open {
            if now_us.since(open.heard_us) >= SILENCE {
                self.status = Status::Silent;
            }
        } else if path.is_empty() {
            self.status = Status::NotConnected;
        } else {
            match open(path, baud).and_then(|port| Ok((port.try_clone()?, port))) {
                Ok((input, port)) => {
                    let _source = start(input);
                    self.open = Some(Open { port, _source, heard_us: now_us });
                    self.status = Status::Waiting;
                }
                Err(error) => self.status = Status::CantOpen { port: path.to_string(), error },
            }
        }
        !was_open && self.is_open()
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Call this when something arrives. `false` if it's left over from a port that has been
    /// closed, and should be ignored.
    pub fn received(&mut self, now_us: Micros) -> bool {
        let Some(open) = &mut self.open else { return false };
        open.heard_us = now_us;
        self.status = Status::Receiving;
        true
    }

    /// Changes the speed. If the port isn't open, the next `check` opens it with the new one.
    pub fn set_baud(&mut self, baud: u32, now_us: Micros) -> io::Result<()> {
        if let Some(open) = &mut self.open {
            configure(&open.port, baud)?;
            open.heard_us = now_us;
            self.status = Status::Waiting;
        }
        Ok(())
    }

    pub fn write(&mut self, data: &[u8]) -> io::Result<()> {
        match &mut self.open {
            Some(open) => open.port.write_all(data),
            None => Err(io::Error::other("not connected")),
        }
    }

    /// Call this when reading fails, or to change the port. The next `check` opens it again.
    pub fn close(&mut self) {
        self.open = None;
        self.status = Status::NotConnected;
    }
}

impl Default for SerialLink {
    fn default() -> Self {
        Self::new()
    }
}

/// Opens a port such as `/dev/ttyUSB0`, with 8 data bits, no parity, 1 stop bit, and no flow
/// control. On macOS use the `/dev/cu.*` name: opening `/dev/tty.*` can wait forever.
pub fn open(path: &str, baud: u32) -> io::Result<File> {
    let port = File::options().read(true).write(true).open(path)?;
    configure(&port, baud)?;
    Ok(port)
}

/// Changes the speed of an open port.
pub fn configure(port: &File, baud: u32) -> io::Result<()> {
    // `stty` sets up whichever port is its input. The settings last while `port` is open.
    let stty = Command::new("stty")
        .arg(baud.to_string())
        .args(["raw", "-echo", "cs8", "-parenb", "-cstopb", "-crtscts", "clocal"])
        // Reads wait for at least one byte.
        .args(["min", "1", "time", "0"])
        .stdin(Stdio::from(port.try_clone()?))
        .output()?;
    if !stty.status.success() {
        let problem = String::from_utf8_lossy(&stty.stderr);
        return Err(io::Error::other(problem.trim().to_string()));
    }
    Ok(())
}

/// Waits for the next bytes: any number of them, at least one.
pub fn read(port: &mut File) -> io::Result<Vec<u8>> {
    let mut data = vec![0; 1024];
    let n = loop {
        match port.read(&mut data) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            result => break result?,
        }
    };
    if n == 0 {
        return Err(io::Error::other("port closed"));
    }
    data.truncate(n);
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_that_cannot_open_says_why_and_ignores_leftovers() {
        let mut link = SerialLink::new();
        let mut check = |path| {
            link.check(path, 115_200, Micros(0), |_| unreachable!("nothing to read"));
            link.status().to_string()
        };
        assert_eq!(check(""), "not connected");
        assert!(check("/dev/no-such-port").starts_with("can't open /dev/no-such-port: "));
        assert!(!link.received(Micros(0)));
        assert!(link.write(b"x").is_err());
        assert!(link.set_baud(9_600, Micros(0)).is_ok());
        link.close();
        assert!(matches!(link.status(), Status::NotConnected));
    }
}
