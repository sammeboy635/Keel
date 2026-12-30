//! Carries messages between nodes, addressed by ID.
//!
//! A component's ID is only its address. Sending to it reaches that component, and sending to 0 reaches
//! all of them, so none can have 0 as its own. What a component hears is up to its `events!`.
//!
//! It also tells every component that wants to know when a param is set, on any node.
//!
//! It carries the same `Message` that the log records. `Frame` is how one would travel over a
//! UDP or serial link.

use std::ops::Deref;

use super::channel::Listener;
use super::error::Malformed;
use super::hub::HubMsg;
use super::log::Emitter;
use super::messages::{Message, ProtoMessage, To};
use super::params::ParamChange;

/// A node's address on the bus. Each instance has one, given to `System::spawn`.
pub type NodeId = u32;

/// Everyone: every other node when sending, any sender when listening. No component has this ID.
pub const ALL_NODES: NodeId = 0;

/// Kinds from this one up are keel's own, and components can't send them.
pub(super) const KEEL_KINDS: u32 = ParamChange::KIND;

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

/// A message that an event listed with `from` or `to self` holds, and who sent it. Read the message's
/// fields directly: `ping.count`.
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

/// One node's end of the bus.
#[derive(Clone)]
pub struct Port {
    /// Says who sends.
    log: Emitter,
}

impl Port {
    /// For whoever `log` belongs to.
    pub fn new(log: Emitter) -> Self {
        Self { log }
    }

    /// Sends `msg` to one node, or to every other node if `dst` is `ALL_NODES`.
    ///
    /// Returns whether the bus took it, not whether it arrived.
    pub fn send<M: ProtoMessage>(&self, dst: NodeId, msg: &M) -> bool {
        const { assert!(M::KIND != 0, "messages of kind 0 aren't sent on the bus") };
        const { assert!(M::KIND < KEEL_KINDS, "only keel sends messages of this kind") };
        self.log.send(self.log.now(), To::Node(dst), M::SCHEMA, msg.to_bytes())
    }

    /// From now on, `event` only hears from `node`, or from everyone if that's `ALL_NODES`.
    pub(super) fn follow(&self, event: usize, node: NodeId) {
        let instance = self.log.source();
        self.log.tell(HubMsg::Follow(Following { instance, event, node }));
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

/// Declare a program's node IDs, numbered from 1 in this order:
///
/// ```
/// use keel_core::prelude::*;
///
/// nodes! {
///     CONSOLE,
///     GNSS,
///     GNSS_PORT,
/// }
///
/// assert_eq!((CONSOLE, GNSS, GNSS_PORT), (1, 2, 3));
/// ```
///
/// Each is a `NodeId` constant. If something outside the program knows the numbers, such as another
/// computer or a saved param that holds one, add new ones at the end.
#[macro_export]
macro_rules! nodes {
    // One at a time, each one more than the one before.
    (@after $before:expr;) => {};
    (@after $before:expr; [$( $meta:tt )*] $vis:vis $name:ident $( $rest:tt )*) => {
        $( $meta )*
        $vis const $name: $crate::bus::NodeId = $before + 1;
        $crate::nodes!(@after $name; $( $rest )*);
    };
    ($( $(#[$meta:meta])* $vis:vis $name:ident ),+ $(,)?) => {
        $crate::nodes!(@after $crate::bus::ALL_NODES; $( [$( #[$meta] )*] $vis $name )+);
    };
}

pub use nodes;

/// A node that hears messages.
pub(super) struct Attached {
    pub id: NodeId,
    /// `None` hears every sender.
    pub from: Option<Following>,
    pub deliver: Listener,
}

impl Attached {
    /// Whether it wants to hear from the sender.
    fn hears(&self, sender: NodeId) -> bool {
        self.from.as_ref().is_none_or(|from| from.node == ALL_NODES || from.node == sender)
    }
}

/// The only sender that one event of an instance wants to hear from.
pub(super) struct Following {
    pub instance: &'static str,
    /// Which of the instance's events.
    pub event: usize,
    pub node: NodeId,
}

/// Who hears what. The hub has the only one, and every message goes through it once.
pub(super) struct Router {
    /// Those who hear what's sent to them.
    nodes: Vec<Attached>,
    /// Those who hear everything: log lines, telemetry, and what's sent to others.
    listeners: Vec<Listener>,
    /// Whether messages between nodes still get through.
    open: bool,
}

impl Router {
    pub fn new() -> Self {
        Self { nodes: Vec::new(), listeners: Vec::new(), open: true }
    }

    pub fn attach(&mut self, node: Attached) {
        self.nodes.push(node);
    }

    pub fn listen(&mut self, listener: Listener) {
        self.listeners.push(listener);
    }

    /// Replaces the `Following` for the same event.
    pub fn follow(&mut self, new: Following) {
        for old in self.nodes.iter_mut().filter_map(|node| node.from.as_mut()) {
            if (old.instance, old.event) == (new.instance, new.event) {
                old.node = new.node;
            }
        }
    }

    /// From now on, messages between nodes are only recorded.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Passes on one message, or says why it couldn't reach the node it's for.
    pub fn route(&mut self, message: &Message) -> Result<(), String> {
        self.listeners.retain(|deliver| deliver(message));
        match message.to {
            To::Node(dst) if self.open => self.route_to(dst, message),
            To::Param => {
                for node in self.nodes.iter().filter(|node| node.hears(message.node)) {
                    (node.deliver)(message);
                }
                Ok(())
            }
            // Only for listeners, or from an instance that is stopping, to one that may have already.
            _ => Ok(()),
        }
    }

    fn route_to(&self, dst: NodeId, message: &Message) -> Result<(), String> {
        let (src, kind) = (message.node, message.schema.kind);
        let mut routed = dst == ALL_NODES;
        for node in self.nodes.iter().filter(|node| node.hears(src)) {
            if node.id == dst || (dst == ALL_NODES && node.id != src) {
                routed |= (node.deliver)(message);
            }
        }
        if !routed {
            return Err(format!("No node {dst} (kind {kind} from node {src})"));
        }
        Ok(())
    }
}
