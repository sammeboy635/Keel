//! Carries everything that components send: messages to each other, log lines, telemetry, and param
//! changes. `from bus` hears what's for that component, and `from all` hears everything.
//!
//! A component's ID is only its address. Sending to it reaches that component, and sending to 0 reaches
//! all of them, so none can have 0 as its own. What a component hears is up to its `events!`.

use std::sync::mpsc::Sender;
use std::time::Duration;

use super::clock::Time;
use super::entry::{LogPacket, Severity};
use super::hub::HubMsg;
use super::messages::{Contents, Msg, Packed, Received};
use super::params::ParamChange;
use super::schema::Schema;
use super::tlm::TELEMETRY;

/// A node's address on the bus. Each instance has one, given to `System::spawn`.
pub type NodeId = u32;

/// Everyone: every other node when sending, any sender when listening. No component has this ID.
pub const ALL_NODES: NodeId = 0;

/// Kinds from this one up are keel's own, and components can't send them.
const KEEL_KINDS: u32 = ParamChange::KIND;

/// Whether it's telemetry.
pub(super) const fn is_tlm(schema: Option<Schema>) -> bool {
    matches!(schema, Some(Schema { kind: TELEMETRY, .. }))
}

/// Whether it's a kind that only keel sends: `ParamChange`, `LogPacket`.
pub(super) const fn is_keels(schema: Option<Schema>) -> bool {
    matches!(schema, Some(Schema { kind: KEEL_KINDS.., .. }))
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
        const { assert!(M::SCHEMA.is_some() || !M::COMMANDS.is_empty(), "only a type declared with `messages!` or `commands!` can be sent") };
        const { assert!(!is_tlm(M::SCHEMA), "telemetry is sent with `tlm!`") };
        const { assert!(!is_keels(M::SCHEMA), "only keel sends messages of this kind") };
        self.send_packed(dst, msg.pack())
    }

    /// Logs one line without keeping any value. If the ground should be able to ask for the
    /// value later, use telemetry instead.
    pub fn log(&self, severity: Severity, text: impl Into<String>) {
        let packet = LogPacket { severity, message: text.into() };
        self.send_packed(ALL_NODES, packet.pack());
    }

    /// Sends everyone what `source` sent in another program, at that time there.
    pub(super) fn send_for(&self, source: String, at: Duration, contents: Packed) {
        let message = Msg { at, source: source.into(), src: self.node, dst: ALL_NODES, contents };
        let _ = self.hub.send(HubMsg::Message(message));
    }

    /// Sends anything, unchecked.
    pub(super) fn send_packed(&self, dst: NodeId, contents: Packed) -> bool {
        let source = self.source.into();
        let message = Msg { at: self.now(), source, src: self.node, dst, contents };
        self.hub.send(HubMsg::Message(message)).is_ok()
    }

    /// From now on, `event` only hears what's in `from`.
    pub(super) fn follow(&self, event: usize, from: Vec<Subscription>) {
        let _ = self.hub.send(HubMsg::Follow { id: self.node, event, from });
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

/// What a component hears: one type of message or any, from one node or from everyone.
///
/// Each event that's listed with `from` or `to` in `events!` becomes one of these. A component whose types
/// are picked where it's spawned has a field with them instead, made with `subscribe`, and lists
/// `Heard(Msg) from MyComponent.field`.
#[derive(Debug, Clone, PartialEq)]
pub struct Subscription {
    /// `None` is any type.
    schema: Option<Schema>,
    /// Who sends it.
    from: NodeId,
    to: Audience,
}

/// Whose messages a component hears.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Audience {
    /// Its own, and what others send to everyone: `from bus`.
    Bus,
    /// Only its own: `to self`.
    Itself,
    /// Everyone's, and what it sends itself: `from all`.
    All,
}

/// The same as `from bus` in `events!`: every `M` that anyone sends to everyone, or to the component that
/// has this. With `subscribe::<LogPacket>()` it's the log.
///
/// `subscribe::<Msg>()` is the same as `from all`: everything that anyone sends, to anyone.
pub fn subscribe<M: Received>() -> Subscription {
    const { assert!(M::Contents::COMMANDS.is_empty(), "commands can't be subscribed to by type: use `Msg`") };
    let to = if M::Contents::SCHEMA.is_some() { Audience::Bus } else { Audience::All };
    Subscription::new::<M>(to)
}

impl Subscription {
    pub(super) fn new<M: Received>(to: Audience) -> Self {
        Self { schema: M::Contents::SCHEMA, from: ALL_NODES, to }
    }

    /// Only those that this node sends.
    pub fn from(self, node: NodeId) -> Self {
        Self { from: node, ..self }
    }

    /// Whatever this node sends to the component, or to everyone.
    pub(super) fn any_from(node: NodeId) -> Self {
        Self { schema: None, from: node, to: Audience::Bus }
    }

    /// Only this type, if it's for any.
    pub(super) fn only(self, schema: Option<Schema>) -> Self {
        Self { schema: self.schema.or(schema), ..self }
    }

    /// Whether it hears everyone's messages, as with `from all`.
    pub fn is_from_all(&self) -> bool {
        self.to == Audience::All
    }

    /// Whether `node` hears `message`, if it has this.
    fn includes(&self, message: &Msg, node: NodeId) -> bool {
        let is_own = message.dst == node;
        let is_for_it = match self.to {
            Audience::All => true,
            Audience::Bus => is_own || (message.dst == ALL_NODES && message.src != node),
            Audience::Itself => is_own,
        };
        is_for_it
            && (self.from == ALL_NODES || self.from == message.src)
            && self.schema.is_none_or(|schema| {
                // The name too, because all telemetry has the same kind. Opening it checks the rest.
                schema.kind == message.schema.kind && schema.name == message.schema.name
            })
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
        Err(format!("No node {dst} ({} from {})", message.schema.name, message.source))
    }
}
