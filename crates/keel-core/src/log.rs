//! The log: one stream of everything that components send.
//!
//! Log lines, telemetry, param changes, and bus messages are all the same thing here: a
//! `Message`. Only its `To` and its schema tell them apart.
//!
//! It keeps and prints nothing itself. It passes everything on to the components that list
//! `Recorded` in their events, such as the console and the recorder, or one type `from log`.

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use super::bus::NodeId;
use super::channel::Listener;
use super::clock::{Clock, Micros};
use super::entry::{LogPacket, Severity};
use super::messages::{Message, ProtoMessage, To};
use super::schema::Schema;

enum LogMsg {
    Record(Message),
    Listen(Listener),
    Sync(Sender<()>),
    Quit,
}

/// One instance's handle to the log, stamped with its name and the mission time.
#[derive(Clone)]
pub struct Emitter {
    source: &'static str,
    node: NodeId,
    pub(super) clock: Clock,
    tx: Sender<LogMsg>,
}

impl Emitter {
    /// The time on the system's clock.
    pub fn now_us(&self) -> Micros {
        Micros::default() + self.clock.now()
    }

    /// The instance's name.
    pub(super) fn source(&self) -> &'static str {
        self.source
    }

    /// The instance's node ID.
    pub(super) fn node(&self) -> NodeId {
        self.node
    }

    /// Makes a message from this instance.
    pub(super) fn message(&self, at_us: Micros, to: To, schema: Schema, payload: Vec<u8>) -> Message {
        Message { at_us, source: self.source, node: self.node, to, schema, payload }
    }

    /// Records one message. Every one goes through here.
    pub(super) fn record(&self, message: Message) {
        let _ = self.tx.send(LogMsg::Record(message));
    }

    /// Records a message from this instance.
    pub fn send(&self, at_us: Micros, to: To, schema: Schema, payload: Vec<u8>) {
        self.record(self.message(at_us, to, schema, payload));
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

    /// A handle for the instance `source`, on node `node`, to send with.
    pub fn emitter(&self, source: &'static str, node: NodeId) -> Emitter {
        Emitter {
            source,
            node,
            clock: self.clock,
            tx: self.tx.clone(),
        }
    }

    /// Passes on everything heard from now on.
    pub fn listen(&self, deliver: impl Fn(&Message) -> bool + Send + 'static) {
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
    let mut listeners: Vec<Listener> = Vec::new();
    for msg in rx {
        match msg {
            LogMsg::Record(message) => listeners.retain(|deliver| deliver(&message)),
            LogMsg::Listen(deliver) => listeners.push(deliver),
            LogMsg::Sync(reply) => {
                let _ = reply.send(());
            }
            LogMsg::Quit => break,
        }
    }
}
