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

enum BusMsg {
    Attach(NodeId, Listener),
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

    /// Tells everyone that one of this instance's params was set. Unlike `send`, this works for
    /// listeners on `ALL_NODES`, and until the last instance has stopped.
    pub(super) fn announce(&self, change: &ParamChange) {
        let now_us = self.log.now_us();
        let message = self.log.message(now_us, To::Param, ParamChange::SCHEMA, change.to_bytes());
        let _ = self.tx.send(BusMsg::Message(message.clone()));
        self.log.record(message);
    }
}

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
        let _ = self.tx.send(BusMsg::Attach(id, Box::new(deliver)));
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
    let mut nodes = Vec::new();
    let mut open = true;
    for msg in rx {
        match msg {
            BusMsg::Attach(id, deliver) => nodes.push((id, deliver)),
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
fn route(message: &Message, nodes: &[(NodeId, Listener)]) -> Result<(), String> {
    let (src, kind) = (message.node, message.schema.kind);
    let To::Node(dst) = message.to else {
        // A param change, for whoever listed it.
        nodes.iter().for_each(|(_, deliver)| {
            deliver(message);
        });
        return Ok(());
    };
    let mut routed = dst == ALL_NODES;
    for (id, deliver) in nodes {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{clock::Clock, entry::LogPacket, log::Log};

    crate::messages! {
        9 Note { 1 n: u32 }
    }

    #[test]
    fn frame_roundtrip_and_validation() {
        let frame = Frame {
            dst: 1,
            src: u32::MAX,
            kind: 9,
            payload: vec![7; 300],
        };
        assert_eq!(Frame::from_bytes(&frame.to_bytes()), Ok(frame.clone()));
        assert!(Frame::from_bytes(
            &Frame {
                src: 0,
                ..frame.clone()
            }
            .to_bytes()
        )
        .is_err());
        assert!(Frame::from_bytes(&Frame { kind: 0, ..frame }.to_bytes()).is_err());
        // dst = 2^32 must not wrap around to a broadcast.
        assert!(
            Frame::from_bytes(&[0x08, 0x80, 0x80, 0x80, 0x80, 0x10, 0x10, 1, 0x18, 9]).is_err()
        );
    }

    #[test]
    fn addressing_rules() {
        let log = Log::spawn(Clock::os());
        let (tx, recorded) = mpsc::channel();
        log.listen(move |item| tx.send(item.clone()).is_ok());
        let bus = Bus::spawn(log.emitter("bus", ALL_NODES));
        let inboxes = [ALL_NODES, 1, 2, 3].map(|id| {
            let (tx, rx) = mpsc::channel();
            bus.attach(id, move |message| tx.send(message.clone()).is_ok());
            rx
        });

        let port = |id| bus.port(log.emitter("test", id));
        assert!(port(2).send(1, &Note { n: 10 }));
        assert!(port(2).send(ALL_NODES, &Note { n: 20 }));
        assert!(port(2).send(77, &Note { n: 30 }));
        assert!(!port(ALL_NODES).send(1, &Note { n: 40 }));
        bus.stop();

        let heard = inboxes.map(|rx| {
            rx.try_iter()
                .map(|m| m.decode::<Note>().unwrap().n)
                .collect::<Vec<_>>()
        });
        assert_eq!(heard[0], [10, 20, 30], "0 hears everything");
        assert_eq!(heard[1], [10, 20], "a node hears its own ID and broadcasts");
        assert!(
            heard[2].is_empty(),
            "the sender doesn't hear its own broadcast"
        );
        assert_eq!(heard[3], [20]);

        log.stop();
        let warnings = recorded.iter().filter(|item| item.source == "bus");
        let warnings: Vec<_> = warnings.map(|w| LogPacket::decode(&w.payload).unwrap()).collect();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].message, "No node 77 (kind 9 from node 2)");
    }
}
