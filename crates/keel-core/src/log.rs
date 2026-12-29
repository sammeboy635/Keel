//! The log: one stream of everything that components send.
//!
//! Log lines, telemetry, param changes, and bus messages are all the same thing here: a
//! proto3 message with its time, source, and schema. Only `To` tells them apart.
//!
//! It keeps and prints nothing itself. It passes everything on to the components that list
//! `Recorded` in their events, such as the console and the recorder.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use super::bus::NodeId;
use super::channel::Deliver;
use super::clock::{Clock, Micros};
use super::entry::{LogPacket, Severity};
use super::messages::ProtoMessage;
use super::schema::Schema;

/// Where a message is going.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum To {
    /// Another component, over the bus.
    Node(NodeId),
    /// The log, as a `LogPacket`.
    Log,
    /// Whoever wants the sender's latest telemetry.
    Tlm,
    /// Whoever wants to know that one of the sender's params was set, as a `ParamChange`.
    Param,
}

/// Any message a component sent. Components that list `Recorded` in `events!` get them all.
#[derive(Debug, Clone)]
pub struct Recorded {
    /// When it was sent, on the system's clock.
    pub at_us: Micros,
    /// The instance that sent it.
    pub source: &'static str,
    /// Where it was going.
    pub to: To,
    /// What kind of message it is, and how to read `payload`.
    pub schema: Schema,
    /// The encoded message.
    pub payload: Vec<u8>,
}

impl Recorded {
    /// A name for this stream of messages, such as `/nav_pinger/PingMsg`.
    pub fn topic(&self) -> String {
        match self.to {
            To::Node(_) => format!("/{}/{}", self.source, self.schema.name),
            To::Log => "/log".to_string(),
            To::Tlm => format!("/{}/tlm", self.source),
            To::Param => format!("/{}/param", self.source),
        }
    }
}

enum LogMsg {
    Record(Recorded),
    Listen(Deliver<Recorded>),
    Sync(Sender<()>),
    Quit,
}

/// One instance's handle to the log, stamped with its name and the mission time.
#[derive(Clone)]
pub struct Emitter {
    source: &'static str,
    clock: Clock,
    tx: Sender<LogMsg>,
}

impl Emitter {
    /// The time on the system's clock.
    pub fn now_us(&self) -> Micros {
        Micros((self.clock.now_us)())
    }

    /// Every message goes through here.
    pub fn send(&self, at_us: Micros, to: To, schema: Schema, payload: Vec<u8>) {
        let _ = self.tx.send(LogMsg::Record(Recorded {
            at_us,
            source: self.source,
            to,
            schema,
            payload,
        }));
    }

    /// Logs one line without keeping any value. If the ground should be able to ask for the
    /// value later, use telemetry instead.
    pub fn write(&self, severity: Severity, text: impl Into<String>) {
        self.line("LogLine", severity, text.into());
    }

    /// Logs one line. `name` is what kind it is, for ground software.
    pub fn line(&self, name: &str, severity: Severity, message: String) {
        let packet = LogPacket {
            timestamp_us: self.now_us(),
            module: self.source.to_string(),
            name: name.to_string(),
            severity,
            message,
        };
        let bytes = packet.to_bytes();
        self.send(packet.timestamp_us, To::Log, LogPacket::SCHEMA, bytes);
    }
}

/// Logs one line, with the severity's name and text as for `format!`:
/// `log!(ctx, WARN, "Can't send: {error}")`.
///
/// `ctx` is anything with a `log` field that's an `Emitter`, such as a `Context` or a `Host`. If
/// the severity is only known at run time, use `ctx.log.write`.
#[macro_export]
macro_rules! log {
    ($ctx:expr, $severity:ident, $($text:tt)+) => {
        $ctx.log.write($crate::entry::Severity::$severity, ::std::format!($($text)+))
    };
}

pub use log;

/// Owns the log's thread.
pub struct Log {
    clock: Clock,
    tx: Sender<LogMsg>,
    thread: JoinHandle<()>,
}

impl Log {
    /// Starts the thread. Everything is stamped with the time from `clock`.
    pub fn spawn(clock: Clock) -> Self {
        let (tx, rx) = mpsc::channel();
        let thread = thread::spawn(move || run(rx));
        Self { clock, tx, thread }
    }

    /// A handle for the instance `source` to send with.
    pub fn emitter(&self, source: &'static str) -> Emitter {
        Emitter {
            source,
            clock: self.clock,
            tx: self.tx.clone(),
        }
    }

    /// Passes on everything heard from now on.
    pub fn listen(&self, deliver: impl Fn(Recorded) -> bool + Send + 'static) {
        let _ = self.tx.send(LogMsg::Listen(Box::new(deliver)));
    }

    /// Waits until everything sent to the log so far has been passed on.
    pub fn sync(&self) {
        let (reply, done) = mpsc::channel();
        let _ = self.tx.send(LogMsg::Sync(reply));
        let _ = done.recv();
    }

    /// Stops after passing on everything sent so far.
    pub fn stop(self) {
        let _ = self.tx.send(LogMsg::Quit);
        let _ = self.thread.join();
    }
}

fn run(rx: Receiver<LogMsg>) {
    let mut listeners: Vec<Deliver<Recorded>> = Vec::new();
    for msg in rx {
        match msg {
            LogMsg::Record(item) => listeners.retain(|deliver| deliver(item.clone())),
            LogMsg::Listen(deliver) => listeners.push(deliver),
            LogMsg::Sync(reply) => {
                let _ = reply.send(());
            }
            LogMsg::Quit => break,
        }
    }
}
