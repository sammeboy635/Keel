//! A pipe that carries wire messages between nodes, addressed by ID.
//!
//! | ID   | Sending to it      | Listening as it          |
//! |------|--------------------|--------------------------|
//! | 0    | reaches every node | hears every frame        |
//! | 1..  | reaches that node  | hears its own ID, plus 0 |
//!
//! Frames enter the pipe as encoded bytes, so a UDP or serial link can carry them as is.

use std::ops::Deref;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use super::channel::Deliver;
use super::entry::Severity;
use super::error::Malformed;
use super::log::{Emitter, To};
use super::messages::ProtoMessage;

/// A node's address on the bus. Each instance has one, given to `System::spawn`.
pub type NodeId = u32;

/// Broadcast when sending; every frame when listening.
pub const ALL_NODES: NodeId = 0;

crate::messages! {
    /// Everything on the bus travels in one of these. A `dst` of `ALL_NODES` is every node.
    /// Replies go to `src`, which is never `ALL_NODES`. `kind` is the payload's
    /// `ProtoMessage::KIND`; each app numbers its own messages, from 1.
    0 Frame { 1 dst: NodeId, 2 src: NodeId, 3 kind: u32, 4 payload: Vec<u8> }
}

impl Frame {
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

/// A message that an event listed with `from bus` holds, and who sent it. Read the message's fields
/// directly: `ping.count`.
#[derive(Debug, Clone, PartialEq)]
pub struct Received<M> {
    /// The node that sent it, for replying.
    pub src: NodeId,
    /// The message itself.
    pub message: M,
}

impl<M: ProtoMessage> Received<M> {
    /// `None` if the frame holds another kind of message or is malformed.
    pub fn from_frame(frame: &Frame) -> Option<Self> {
        const { assert!(M::KIND != 0, "messages of kind 0 aren't sent on the bus") };
        let message = frame.decode()?;
        Some(Self { src: frame.src, message })
    }
}

impl<M> Deref for Received<M> {
    type Target = M;

    fn deref(&self) -> &M {
        &self.message
    }
}

enum BusMsg {
    Attach(NodeId, Deliver<Frame>),
    Frame(Vec<u8>),
    Quit,
}

/// One node's end of the pipe.
pub struct Port {
    id: NodeId,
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
        if self.id == ALL_NODES {
            return false;
        }
        let now_us = self.log.now_us();
        let frame = Frame {
            dst,
            src: self.id,
            kind: M::KIND,
            payload: msg.to_bytes(),
        };
        let sent = self.tx.send(BusMsg::Frame(frame.to_bytes())).is_ok();
        if sent {
            self.log
                .send(now_us, To::Node(dst), M::SCHEMA, frame.payload);
        }
        sent
    }
}

/// Owns the thread that routes frames.
pub struct Bus {
    tx: Sender<BusMsg>,
    thread: JoinHandle<()>,
}

impl Bus {
    /// Starts the thread. `log` is where it warns about frames it can't deliver.
    pub fn spawn(log: Emitter) -> Self {
        let (tx, rx) = mpsc::channel();
        let thread = thread::spawn(move || run(rx, log));
        Self { tx, thread }
    }

    /// `log` is the sender's own, where everything it sends is recorded.
    pub fn port(&self, id: NodeId, log: Emitter) -> Port {
        let tx = self.tx.clone();
        Port { id, tx, log }
    }

    /// Calls `deliver` with every frame that node `id` should hear.
    pub fn attach(&self, id: NodeId, deliver: impl Fn(Frame) -> bool + Send + 'static) {
        let _ = self.tx.send(BusMsg::Attach(id, Box::new(deliver)));
    }

    /// Stops after routing everything sent so far.
    pub fn stop(self) {
        let _ = self.tx.send(BusMsg::Quit);
        let _ = self.thread.join();
    }
}

fn run(rx: Receiver<BusMsg>, log: Emitter) {
    let mut nodes = Vec::new();
    for msg in rx {
        match msg {
            BusMsg::Attach(id, deliver) => nodes.push((id, deliver)),
            BusMsg::Frame(wire) => {
                if let Err(problem) = route(&wire, &nodes) {
                    log.write(Severity::WARN, problem);
                }
            }
            BusMsg::Quit => break,
        }
    }
}

/// Delivers one encoded frame, or says why it couldn't.
fn route(wire: &[u8], nodes: &[(NodeId, Deliver<Frame>)]) -> Result<(), String> {
    let frame = Frame::from_bytes(wire)
        .map_err(|_| format!("Dropped malformed frame ({} bytes)", wire.len()))?;
    let Frame { dst, src, kind, .. } = frame;
    let mut routed = dst == ALL_NODES;
    for (id, deliver) in nodes {
        let addressed = *id == dst || (dst == ALL_NODES && *id != src);
        if addressed || *id == ALL_NODES {
            let delivered = deliver(frame.clone());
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
        log.listen(move |item| tx.send(item).is_ok());
        let bus = Bus::spawn(log.emitter("bus"));
        let inboxes = [ALL_NODES, 1, 2, 3].map(|id| {
            let (tx, rx) = mpsc::channel();
            bus.attach(id, move |frame| tx.send(frame).is_ok());
            rx
        });

        let port = |id| bus.port(id, log.emitter("test"));
        assert!(port(2).send(1, &Note { n: 10 }));
        assert!(port(2).send(ALL_NODES, &Note { n: 20 }));
        assert!(port(2).send(77, &Note { n: 30 }));
        assert!(!port(ALL_NODES).send(1, &Note { n: 40 }));
        bus.stop();

        let heard = inboxes.map(|rx| {
            rx.try_iter()
                .map(|f| f.decode::<Note>().unwrap().n)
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
