//! Carries everything that components send: messages to each other, log lines, telemetry, and param
//! changes. `from bus` hears what's for that component, and `from all` hears everything.
//!
//! A component's ID is only its address. Sending to it reaches that component, and sending to 0 reaches
//! all of them, so none can have 0 as its own. What a component hears is up to its `events!`.
//!
//! `Frame` is how a message would travel over a UDP or serial link.

use std::sync::mpsc::Sender;
use std::time::Duration;

use super::clock::Time;
use super::entry::{LogPacket, Severity};
use super::error::Malformed;
use super::hub::HubMsg;
use super::messages::{Contents, Msg, Packed, To};
use super::params::ParamChange;

/// A node's address on the bus. Each instance has one, given to `System::spawn`.
pub type NodeId = u32;

/// Everyone: every other node when sending, any sender when listening. No component has this ID.
pub const ALL_NODES: NodeId = 0;

/// Kinds from this one up are keel's own, and components can't send them.
const KEEL_KINDS: u32 = ParamChange::KIND;

/// Whether it's a kind that is only recorded, never sent to a node.
pub(super) const fn is_kept(kind: Option<u32>) -> bool {
    matches!(kind, Some(0))
}

/// Whether it's a kind that only keel sends: `ParamChange`.
pub(super) const fn is_keels(kind: Option<u32>) -> bool {
    matches!(kind, Some(KEEL_KINDS..))
}

crate::messages! {
    /// A bus message as bytes, for a link to another computer. A `dst` of `ALL_NODES` is every node.
    /// Replies go to `src`, which is never `ALL_NODES`. `kind` is the payload's
    /// `KIND`; each app numbers its own messages, from 1.
    0 Frame { 1 dst: NodeId, 2 src: NodeId, 3 kind: u32, 4 payload: Vec<u8> }
}

impl Frame {
    /// The frame for `message`, or `None` if it wasn't sent on the bus.
    pub fn new(message: &Msg) -> Option<Self> {
        let To::Node(dst) = message.to else { return None };
        let (src, kind) = (message.src, message.schema.kind);
        Some(Self { dst, src, kind, payload: message.payload.clone() })
    }

    /// Fails on malformed bytes and on frames without a sender or kind.
    pub fn from_bytes(data: &[u8]) -> Result<Self, Malformed> {
        let frame = Self::decode(data)?;
        let valid = frame.src != ALL_NODES && frame.kind != 0;
        valid.then_some(frame).ok_or(Malformed)
    }
}

/// One instance's end of the bus, `ctx.bus`. Everything that it sends goes through here, stamped with
/// its name, its ID, and the time.
#[derive(Clone)]
pub struct Bus {
    source: &'static str,
    node: NodeId,
    pub(super) time: Time,
    hub: Sender<HubMsg>,
}

impl Bus {
    pub(super) fn new(source: &'static str, node: NodeId, time: Time, hub: Sender<HubMsg>) -> Self {
        Self { source, node, time, hub }
    }

    /// The time since the system's clock read zero.
    pub fn now(&self) -> Duration {
        self.time.now()
    }

    /// Sends `msg` to one node, or to every other node if `dst` is `ALL_NODES`.
    ///
    /// Returns whether the bus took it, not whether it arrived: `false` if the system has shut down.
    pub fn send<M: Contents>(&self, dst: NodeId, msg: &M) -> bool {
        const { assert!(M::KIND.is_some(), "only a type declared with `messages!` or `commands!` can be sent") };
        const { assert!(!is_kept(M::KIND), "messages of kind 0 aren't sent on the bus") };
        const { assert!(!is_keels(M::KIND), "only keel sends messages of this kind") };
        self.send_packed(To::Node(dst), msg.pack())
    }

    /// Logs one line without keeping any value. If the ground should be able to ask for the
    /// value later, use telemetry instead.
    pub fn log(&self, severity: Severity, text: impl Into<String>) {
        self.log_as("LogLine", severity, text.into());
    }

    /// Logs one line. `name` is what kind it is, for ground software.
    pub fn log_as(&self, name: &str, severity: Severity, message: String) {
        let packet = LogPacket {
            timestamp_us: self.now(),
            module: self.source.to_string(),
            name: name.to_string(),
            severity,
            message,
        };
        self.send_at(packet.timestamp_us, To::Log, packet.pack());
    }

    /// Sends anything, unchecked.
    pub(super) fn send_packed(&self, to: To, contents: Packed) -> bool {
        self.send_at(self.now(), to, contents)
    }

    fn send_at(&self, at: Duration, to: To, contents: Packed) -> bool {
        let message = Msg { at, source: self.source, src: self.node, to, contents };
        self.hub.send(HubMsg::Message(message)).is_ok()
    }

    /// From now on, `event` only hears from `node`, or from everyone if that's `ALL_NODES`.
    pub(super) fn follow(&self, event: usize, node: NodeId) {
        let _ = self.hub.send(HubMsg::Follow { id: self.node, event, from: node });
    }
}

/// Sends a message to one node, or to every other node with `ALL_NODES`:
/// `send!(ctx, ALL_NODES, Position { latitude, longitude })`.
///
/// `ctx` is the `Context`. The message is only borrowed, so it can still be used afterwards.
/// Returns the same as `Bus::send`: whether the bus took it.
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

/// Which messages someone hears.
pub enum Hears {
    /// Everything that anyone sends: for `from all`.
    All,
    /// What's sent to this node, and what others send to everyone: for `from bus` and `to self`.
    To(NodeId),
    /// The same, but only what the node `from` sends, or anyone if that's `ALL_NODES`: for `from` a param or
    /// a field. `event` tells this node's events apart, so that `from` can change.
    ToFrom {
        /// Who it's sent to.
        id: NodeId,
        /// Which of its events.
        event: usize,
        /// Who sends it.
        from: NodeId,
    },
}

impl Hears {
    /// Whether that includes what `src` sends to the node `dst`. Without a `dst`, it isn't for any node.
    fn includes(&self, src: NodeId, dst: Option<NodeId>) -> bool {
        let (id, from) = match *self {
            Self::All => return true,
            Self::To(id) => (id, ALL_NODES),
            Self::ToFrom { id, from, .. } => (id, from),
        };
        let is_for_it = dst == Some(id) || (dst == Some(ALL_NODES) && src != id);
        is_for_it && (from == ALL_NODES || from == src)
    }
}

/// Someone who hears messages.
pub(super) struct Listener {
    pub hears: Hears,
    /// Hands it a message; `false` if it has stopped.
    pub deliver: Box<dyn Fn(&Msg) -> bool + Send>,
}

/// Who hears what. The hub has the only one, and every message goes through it once.
pub(super) struct Router {
    listeners: Vec<Listener>,
    /// Whether messages still reach the nodes they're for.
    open: bool,
}

impl Router {
    pub fn new() -> Self {
        Self { listeners: Vec::new(), open: true }
    }

    pub fn listen(&mut self, listener: Listener) {
        self.listeners.push(listener);
    }

    /// From now on, that event of `node` only hears `new`.
    pub fn follow(&mut self, node: NodeId, which: usize, new: NodeId) {
        for listener in &mut self.listeners {
            match &mut listener.hears {
                Hears::ToFrom { id, event, from } if (*id, *event) == (node, which) => *from = new,
                _ => {}
            }
        }
    }

    /// From now on, only `Hears::All` hears anything.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Passes on one message, or says why it couldn't reach the node it's for.
    pub fn route(&mut self, message: &Msg) -> Result<(), String> {
        let dst = match message.to {
            To::Node(dst) if self.open => Some(dst),
            // For no node, or from an instance that is stopping, to one that may have already.
            _ => None,
        };
        let mut arrived = matches!(dst, None | Some(ALL_NODES));
        self.listeners.retain(|listener| {
            if !listener.hears.includes(message.src, dst) {
                return true;
            }
            let running = (listener.deliver)(message);
            arrived |= running && !matches!(listener.hears, Hears::All);
            running
        });
        if arrived {
            return Ok(());
        }
        let (to, name, source) = (dst.unwrap_or_default(), message.schema.name, message.source);
        Err(format!("No node {to} ({name} from {source})"))
    }
}
