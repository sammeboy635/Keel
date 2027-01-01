//! Who hears what. Everything that components send goes through the hub's `Router`: messages to each other, log lines, telemetry, and param
//! changes. `Ping(PingMsg)` in `events!` hears what's for that component or for everyone, and `from all`
//! hears everything.
//!
//! A component's ID is only its address. Sending to it reaches that component, and sending to 0 reaches
//! all of them, so none can have 0 as its own. What a component hears is up to its `events!`.

use super::messages::{Contents, Msg, Received};
use super::params::ParamAsk;
use super::schema::{Group, Schema};

/// A node's address. Each instance has one, given to `System::spawn`.
pub type NodeId = u32;

/// Everyone: every other node when sending, any sender when listening. No component has this ID.
pub const ALL_NODES: NodeId = 0;

/// Whether it's telemetry.
pub(super) const fn is_tlm(schema: Option<Schema>) -> bool {
    matches!(schema, Some(Schema { group: Group::Telemetry, .. }))
}

/// Whether only keel sends it, such as `ParamChange`. Any component can send a `ParamAsk`.
pub(super) const fn is_keels(schema: Option<Schema>) -> bool {
    matches!(schema, Some(Schema { group: Group::Keel, kind, .. }) if kind != ParamAsk::SCHEMA.kind)
}

/// Only compiles if a component may send an `M`.
pub(super) fn check_sendable<M: Contents>() {
    const { assert!(M::SCHEMA.is_some() || !M::COMMANDS.is_empty(), "only a type declared with `messages!` or `commands!` can be sent") };
    const { assert!(!is_tlm(M::SCHEMA), "telemetry is sent with `tlm!`") };
    const { assert!(!is_keels(M::SCHEMA), "only keel sends messages of this kind") };
}

/// Sends a message to one node, or to every other node with `ALL_NODES`:
/// `send!(ctx, ALL_NODES, Position { latitude, longitude })`.
///
/// `ctx` is the `Context`. The message is only borrowed, so it can still be used afterwards.
/// Returns the same as `ctx.send`: whether it was taken, not whether it arrived.
#[macro_export]
macro_rules! send {
    ($ctx:expr, $to:expr, $message:expr $(,)?) => {
        $ctx.send($to, &$message)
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
        $vis const $name: $crate::router::NodeId = $before + 1;
        $crate::nodes!(@after $name; $( $rest )*);
    };
    ($( $(#[$meta:meta])* $vis:vis $name:ident ),+ $(,)?) => {
        $crate::nodes!(@after $crate::router::ALL_NODES; $( [$( #[$meta] )*] $vis $name )+);
    };
}

pub use nodes;

/// What a component hears: one type of message or any, from one node or from everyone.
///
/// Each event that holds a message in `events!` becomes one of these. A component whose types
/// are picked where it's spawned has a field with them instead, made with `subscribe`, and lists
/// `Heard(Msg) from MyComponent.field`.
#[derive(Debug, Clone, PartialEq)]
pub struct Subscription {
    kind: Kind,
    /// Who sends it.
    from: NodeId,
    /// Whether it also hears what's sent to others, and what the component sends itself.
    from_all: bool,
}

/// Which type of message a component hears.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    Any,
    One(Schema),
    /// Any command. Opening it checks whether it's one of the component's.
    Commands,
}

/// The same as `Ping(PingMsg)` in `events!`: every `M` that anyone sends to everyone, or to the component that
/// has this. With `subscribe::<LogPacket>()` it's the log.
///
/// `subscribe::<Msg>()` is the same as `from all`: everything that anyone sends, to anyone.
pub fn subscribe<M: Received>() -> Subscription {
    const { assert!(M::Contents::COMMANDS.is_empty(), "commands can't be subscribed to by type: use `Msg`") };
    let plain = Subscription::new::<M>();
    if plain.kind == Kind::Any { plain.all() } else { plain }
}

impl Subscription {
    /// Every `M` that's sent to the component, or to everyone.
    pub(super) fn new<M: Received>() -> Self {
        let kind = match M::Contents::SCHEMA {
            Some(schema) => Kind::One(schema),
            None if M::Contents::COMMANDS.is_empty() => Kind::Any,
            None => Kind::Commands,
        };
        Self { kind, from: ALL_NODES, from_all: false }
    }

    /// Also those that are sent to others.
    pub(super) fn all(self) -> Self {
        Self { from_all: true, ..self }
    }

    /// Only those that this node sends.
    pub fn from(self, node: NodeId) -> Self {
        Self { from: node, ..self }
    }

    /// Whatever this node sends to the component, or to everyone.
    pub(super) fn any_from(node: NodeId) -> Self {
        Self { kind: Kind::Any, from: node, from_all: false }
    }

    /// Only this type, if it's for any.
    pub(super) fn only(self, schema: Option<Schema>) -> Self {
        match (self.kind, schema) {
            (Kind::Any, Some(schema)) => Self { kind: Kind::One(schema), ..self },
            _ => self,
        }
    }

    /// Whether it hears everyone's messages, as with `from all`.
    pub fn is_from_all(&self) -> bool {
        self.from_all
    }

    /// Whether `node` hears `message`, if it has this.
    fn includes(&self, message: &Msg, node: NodeId) -> bool {
        let is_for_it = message.dst == node || (message.dst == ALL_NODES && message.src != node);
        (self.from_all || is_for_it)
            && (self.from == ALL_NODES || self.from == message.src)
            && self.kind.includes(&message.schema)
    }
}

impl Kind {
    fn includes(&self, sent: &Schema) -> bool {
        match self {
            Self::Any => true,
            // The name too, because all telemetry has the same number. Opening it checks the rest.
            Self::One(schema) => {
                (schema.group, schema.kind) == (sent.group, sent.kind) && schema.name == sent.name
            }
            Self::Commands => sent.group == Group::Command,
        }
    }
}

/// Someone who hears messages.
pub(super) struct Listener {
    /// Whose this is.
    pub node: NodeId,
    /// Which of its events this is, so that what that one hears can change. `None` if it can't.
    pub event: Option<usize>,
    pub hears: Vec<Subscription>,
    /// Hands it a message; `false` if it has stopped.
    pub deliver: Box<dyn Fn(&Msg) -> bool + Send>,
}

/// Who hears what. The hub has the only one, and every message goes through it once.
pub(super) struct Router {
    listeners: Vec<Listener>,
    /// Whether no component is stopping yet.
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
    pub fn follow(&mut self, node: NodeId, event: usize, new: Vec<Subscription>) {
        let mut listeners = self.listeners.iter_mut();
        if let Some(listener) = listeners.find(|l| l.node == node && l.event == Some(event)) {
            listener.hears = new;
        }
    }

    /// `node` has stopped.
    pub fn leave(&mut self, node: NodeId) {
        self.listeners.retain(|listener| listener.node != node);
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    /// From now on, whoever a message is for may have stopped already.
    pub fn close(&mut self) {
        self.open = false;
    }

    /// Passes on one message, or says why it couldn't reach the node it's for.
    pub fn route(&mut self, message: &Msg) -> Result<(), String> {
        let mut missing = (self.open && message.dst != ALL_NODES).then_some(message.dst);
        self.listeners.retain(|Listener { node, hears, deliver, .. }| {
            missing = missing.filter(|dst| dst != node);
            let is_wanted = hears.iter().any(|subscription| subscription.includes(message, *node));
            !is_wanted || deliver(message)
        });
        let Some(dst) = missing else { return Ok(()) };
        Err(format!("No node {dst} ({} from node {})", message.schema.name, message.src))
    }
}
