//! A pipe that carries wire messages between nodes, addressed by ID.
//!
//! | ID   | Sending to it      | Listening as it          |
//! |------|--------------------|--------------------------|
//! | 0    | reaches every node | hears every message      |
//! | 1..  | reaches that node  | hears its own ID, plus 0 |
//!
//! It also tells every component that wants to know when a param is set, on any node.
//!
//! The pipe carries the same `Message` that the log records. `Frame` is how one would travel over a
//! UDP or serial link.

use std::ops::Deref;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use super::channel::Listener;
use super::entry::Severity;
use super::error::Malformed;
use super::log::Emitter;
use super::messages::{Message, ProtoMessage, To};
use super::params::ParamChange;

/// A node's address on the bus. Each instance has one, given to `System::spawn`.
pub type NodeId = u32;

/// Broadcast when sending; every message when listening.
pub const ALL_NODES: NodeId = 0;

/// Kinds from this one up are keel's own, and components can't send them.
const KEEL_KINDS: u32 = ParamChange::KIND;

crate::messages! {
    /// A bus message as bytes, for a link to another computer. A `dst` of `ALL_NODES` is every node.
    /// Replies go to `src`, which is never `ALL_NODES`. `kind` is the payload's
    /// `ProtoMessage::KIND`; each app numbers its own messages, from 1.
    0 Frame { 1 dst: NodeId, 2 src: NodeId, 3 kind: u32, 4 payload: Vec<u8> }
}

impl Frame {
    /// The frame for `message`, or `None` if it wasn't sent on the bus.
    pub fn new(message: &Message) -> Option<Self> {
        let To::Node(dst) = message.to else { return None };
        let (src, kind) = (message.node, message.schema.kind);
        Some(Self { dst, src, kind, payload: message.payload.clone() })
    }

    /// The payload as an `M`, or `None` if it is another kind of message or malformed.
    pub fn decode<M: ProtoMessage>(&self) -> Option<M> {
        (self.kind == M::KIND).then(|| M::decode(&self.payload).ok())?
    }

    /// Fails on malformed bytes and on frames without a sender or kind.
    pub fn from_bytes(data: &[u8]) -> Result<Self, Malformed> {
        let frame = <Self as ProtoMessage>::decode(data)?;
        let valid = frame.src != ALL_NODES && frame.kind != 0;
        valid.then_some(frame).ok_or(Malformed)
    }
}

/// A message that an event listed with `from bus` or `from log` holds, and who sent it. Read the message's fields
/// directly: `ping.count`.
#[derive(Debug, Clone, PartialEq)]
pub struct Received<M> {
    /// The node that sent it, for replying.
    pub src: NodeId,
    /// The name of the instance that sent it.
    pub source: &'static str,
    /// The message itself.
    pub message: M,
}

impl<M: ProtoMessage> Received<M> {
    /// `None` if it's another kind of message or malformed.
    pub fn from_message(message: &Message) -> Option<Self> {
        Some(Self { src: message.node, source: message.source, message: message.decode()? })
    }
}

impl<M> Deref for Received<M> {
    type Target = M;

    fn deref(&self) -> &M {
        &self.message
    }
}

/// Someone who hears messages.
struct Attached {
    id: NodeId,
    /// `None` hears every sender.
    from: Option<Following>,
    deliver: Listener,
}

impl Attached {
    /// Whether it wants to hear from the sender.
    fn hears(&self, sender: NodeId) -> bool {
        self.from.as_ref().is_none_or(|from| from.node == ALL_NODES || from.node == sender)
    }
}

/// The only sender that one event of an instance wants to hear from.
struct Following {
    instance: &'static str,
    /// Which of the instance's events.
    event: usize,
    node: NodeId,
}

enum BusMsg {
    Attach(Attached),
    /// Replaces the `Following` for the same event.
    Follow(Following),
    Message(Message),
    /// From now on, only pass on param changes.
    Close,
    Sync(Sender<()>),
    Quit,
}

/// One node's end of the pipe.
#[derive(Clone)]
pub struct Port {
    tx: Sender<BusMsg>,
    log: Emitter,
}

impl Port {
    /// Sends `msg` to one node, or to every other node if `dst` is `ALL_NODES`.
    ///
    /// Returns whether the pipe took it, not whether it arrived. Listeners on `ALL_NODES` have
    /// no address to reply to, so they can't send.
    pub fn send<M: ProtoMessage>(&self, dst: NodeId, msg: &M) -> bool {
        const { assert!(M::KIND != 0, "messages of kind 0 aren't sent on the bus") };
        const { assert!(M::KIND < KEEL_KINDS, "only keel sends messages of this kind") };
        if self.log.node() == ALL_NODES {
            return false;
        }
        let now_us = self.log.now_us();
        let message = self.log.message(now_us, To::Node(dst), M::SCHEMA, msg.to_bytes());
        let sent = self.tx.send(BusMsg::Message(message.clone())).is_ok();
        if sent {
            self.log.record(message);
        }
        sent
    }

    /// From now on, `event` only hears from `node`, or from everyone if that's `ALL_NODES`.
    pub(super) fn follow(&self, event: usize, node: NodeId) {
        let instance = self.log.source();
        let _ = self.tx.send(BusMsg::Follow(Following { instance, event, node }));
    }

    /// Tells everyone that one of this instance's params was set. Unlike `send`, this works for
    /// listeners on `ALL_NODES`, and until the last instance has stopped.
    pub(super) fn announce(&self, change: &ParamChange) {
        let now_us = self.log.now_us();
        let message = self.log.message(now_us, To::Param, ParamChange::SCHEMA, change.to_bytes());
        let _ = self.tx.send(BusMsg::Message(message.clone()));
        self.log.record(message);
    }
}

/// Sends a message to one node, or to every other node with `ALL_NODES`:
/// `send!(ctx, ALL_NODES, Position { latitude, longitude })`.
///
/// `ctx` is the `Context`. The message is only borrowed, so it can still be used afterwards.
/// Returns the same as `Port::send`: whether the bus took it.
#[macro_export]
macro_rules! send {
    ($ctx:expr, $to:expr, $message:expr $(,)?) => {
        $ctx.bus.send($to, &$message)
    };
}

pub use send;

/// Owns the thread that routes messages.
pub struct Bus {
    tx: Sender<BusMsg>,
    thread: JoinHandle<()>,
}

impl Bus {
    /// Starts the thread. `log` is where it warns about messages it can't deliver.
    pub fn spawn(log: Emitter) -> Self {
        let (tx, rx) = mpsc::channel();
        let thread = thread::spawn(move || run(rx, log));
        Self { tx, thread }
    }

    /// `log` is the sender's own, which says who it is and records everything it sends.
    pub fn port(&self, log: Emitter) -> Port {
        Port { tx: self.tx.clone(), log }
    }

    /// Calls `deliver` with every message that node `id` should hear.
    pub fn attach(&self, id: NodeId, deliver: impl Fn(&Message) -> bool + Send + 'static) {
        let deliver = Box::new(deliver);
        let _ = self.tx.send(BusMsg::Attach(Attached { id, from: None, deliver }));
    }

    /// The same, but only for messages from one node, which `Port::follow` changes. `event` is a
    /// number that the instance uses for only this.
    pub(super) fn attach_from(
        &self,
        id: NodeId,
        instance: &'static str,
        event: usize,
        node: NodeId,
        deliver: impl Fn(&Message) -> bool + Send + 'static,
    ) {
        let from = Some(Following { instance, event, node });
        let deliver = Box::new(deliver);
        let _ = self.tx.send(BusMsg::Attach(Attached { id, from, deliver }));
    }

    /// Drops messages between nodes from now on, after routing those sent so far. Param changes
    /// still get through.
    pub fn close(&self) {
        let _ = self.tx.send(BusMsg::Close);
        self.sync();
    }

    /// Waits until everything sent so far has been routed.
    pub fn sync(&self) {
        let (reply, done) = mpsc::channel();
        let _ = self.tx.send(BusMsg::Sync(reply));
        let _ = done.recv();
    }

    /// Stops after routing everything sent so far.
    pub fn stop(self) {
        let _ = self.tx.send(BusMsg::Quit);
        let _ = self.thread.join();
    }
}

fn run(rx: Receiver<BusMsg>, log: Emitter) {
    let mut nodes: Vec<Attached> = Vec::new();
    let mut open = true;
    for msg in rx {
        match msg {
            BusMsg::Attach(node) => nodes.push(node),
            BusMsg::Follow(new) => {
                for old in nodes.iter_mut().filter_map(|node| node.from.as_mut()) {
                    if (old.instance, old.event) == (new.instance, new.event) {
                        old.node = new.node;
                    }
                }
            }
            // From an instance that is stopping, to one that may have stopped already.
            BusMsg::Message(message) if !open && message.to != To::Param => {}
            BusMsg::Message(message) => {
                if let Err(problem) = route(&message, &nodes) {
                    log.write(Severity::WARN, problem);
                }
            }
            BusMsg::Close => open = false,
            BusMsg::Sync(reply) => {
                let _ = reply.send(());
            }
            BusMsg::Quit => break,
        }
    }
}

/// Delivers one message, or says why it couldn't.
fn route(message: &Message, nodes: &[Attached]) -> Result<(), String> {
    let (src, kind) = (message.node, message.schema.kind);
    let nodes = nodes.iter().filter(|node| node.hears(src));
    let To::Node(dst) = message.to else {
        // A param change, for whoever listed it.
        nodes.for_each(|node| {
            (node.deliver)(message);
        });
        return Ok(());
    };
    let mut routed = dst == ALL_NODES;
    for Attached { id, deliver, .. } in nodes {
        let addressed = *id == dst || (dst == ALL_NODES && *id != src);
        if addressed || *id == ALL_NODES {
            let delivered = deliver(message);
            routed |= addressed && delivered;
        }
    }
    if !routed {
        return Err(format!("No node {dst} (kind {kind} from node {src})"));
    }
    Ok(())
}
