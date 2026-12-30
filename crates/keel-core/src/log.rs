//! The log: one stream of everything that components send.
//!
//! Log lines, telemetry, param changes, and bus messages are all the same thing here: a
//! `Message`. Only its `To` and its schema tell them apart.
//!
//! It keeps and prints nothing itself. It passes everything on to the components that list
//! `Recorded` in their events, such as the console and the recorder, or one type `from log`.

use std::sync::mpsc::Sender;
use std::time::Duration;

use super::bus::NodeId;
use super::clock::Time;
use super::entry::{LogPacket, Severity};
use super::hub::HubMsg;
use super::messages::{Message, ProtoMessage, To};
use super::schema::Schema;

/// One instance's handle to the log, stamped with its name and the mission time.
#[derive(Clone)]
pub struct Emitter {
    source: &'static str,
    node: NodeId,
    pub(super) time: Time,
    hub: Sender<HubMsg>,
}

impl Emitter {
    pub(super) fn new(source: &'static str, node: NodeId, time: Time, hub: Sender<HubMsg>) -> Self {
        Self { source, node, time, hub }
    }

    /// The time since the system's clock read zero.
    pub fn now(&self) -> Duration {
        self.time.now()
    }

    /// The instance's name.
    pub(super) fn source(&self) -> &'static str {
        self.source
    }

    /// The instance's node ID.
    pub(super) fn node(&self) -> NodeId {
        self.node
    }

    /// Sends a message from this instance to the hub, which everything goes through. `false` if the
    /// system has shut down.
    pub fn send(&self, at: Duration, to: To, schema: Schema, payload: Vec<u8>) -> bool {
        let message = Message { at, source: self.source, node: self.node, to, schema, payload };
        self.tell(HubMsg::Message(message))
    }

    pub(super) fn tell(&self, msg: HubMsg) -> bool {
        self.hub.send(msg).is_ok()
    }

    /// Logs one line without keeping any value. If the ground should be able to ask for the
    /// value later, use telemetry instead.
    pub fn write(&self, severity: Severity, text: impl Into<String>) {
        self.line("LogLine", severity, text.into());
    }

    /// Logs one line. `name` is what kind it is, for ground software.
    pub fn line(&self, name: &str, severity: Severity, message: String) {
        let packet = LogPacket {
            timestamp_us: self.now(),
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
