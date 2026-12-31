//! The component, and what `forward` makes for it.

use std::time::Duration;

use keel_core::bus::{Bus, Frame};
use keel_core::events::Nodes;
use keel_core::messages::{Contents, Packed};
use keel_core::prelude::*;
use keel_core::schema::Schema;
use keel_stream::{StreamBytes, StreamStatus};

/// A type of message for a `Link` to forward. Made with `forward`.
pub struct Forward {
    schema: Schema,
    node: NodeId,
    every: Duration,
    /// Sends one from the other side to everyone here, unless it's malformed.
    publish: fn(&Bus, &Packed),
}

/// Forwards every `M` that anyone sends to everyone. Only for types declared with `messages!`: commands
/// aren't forwarded, because a link can't tell who sent them.
pub fn forward<M: Contents + Default>() -> Forward {
    Forward {
        // The same for each message of a type, so an empty one has it too.
        schema: M::default().pack().schema,
        node: ALL_NODES,
        every: Duration::ZERO,
        publish: |bus, packed| {
            if let Some(message) = M::unpack(packed) {
                bus.send(ALL_NODES, &message);
            }
        },
    }
}

impl Forward {
    /// Only those that this node sends.
    pub fn from(self, node: NodeId) -> Self {
        Self { node, ..self }
    }

    /// At most one in this much time. Of those that come sooner, the last one is sent once it's over.
    pub fn every(self, every: Duration) -> Self {
        Self { every, ..self }
    }

    fn includes(&self, message: &Msg) -> bool {
        self.schema == message.schema && [ALL_NODES, message.src].contains(&self.node)
    }
}

/// For `from Link.forward`.
impl Nodes for Forward {
    fn ids(&self) -> Vec<NodeId> {
        vec![self.node]
    }
}

events! {
    pub enum LinkEvent {
        /// Something that one of those nodes sent, maybe to forward.
        Sent(Msg) from Link.forward,
        /// A packet from the other side.
        Arrived(StreamBytes) from Link.port,
        Port(StreamStatus) from Link.port,
        /// The `every` of this route is over.
        Rested(usize),
    }
}

/// Forwards messages between two computers that both run this. Each only takes the types that its own
/// `forward` lists, so list the same ones on both.
///
/// What arrives is sent to everyone on this side, from this link's ID. So a component can hear the
/// other side's with `There(Position) from Map.link`, and this side's with `from Map.gnss`.
///
/// It forwards what those nodes send to everyone, or to the link itself. So a component that sends to one
/// node, and gets an answer, can do that with the other side if it's given the link's ID instead.
///
/// Messages can get lost on the way, and those sent while the port is closed are. Nothing is encrypted or
/// signed, so whoever can reach the port can read and fake them.
///
/// Spawn it before its port, or it misses that the port opened.
pub struct Link {
    /// The node with the port. It must send and receive whole packets, as `Udp` does.
    pub port: NodeId,
    /// What to forward, and from whom. If the port is slow, use `every` for what's sent often.
    pub forward: Vec<Forward>,
}

impl Component for Link {
    type Event = LinkEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let mut routes = Vec::new();
        for (index, forward) in self.forward.into_iter().enumerate() {
            let timer = ctx.timer(move || LinkEvent::Rested(index));
            routes.push(Route { forward, timer, resting: false, latest: None });
        }
        let mut open = false;

        while let Some(event) = ctx.next().await {
            match event {
                LinkEvent::Sent(message) if open => {
                    let route = routes.iter_mut().find(|route| route.forward.includes(&message));
                    let (Some(route), Some(frame)) = (route, Frame::new(&message)) else { continue };
                    if route.resting {
                        route.latest = Some(frame);
                    } else {
                        route.send(&frame, self.port, &mut ctx);
                    }
                }
                LinkEvent::Rested(index) => {
                    let route = &mut routes[index];
                    route.resting = false;
                    if let Some(frame) = route.latest.take() {
                        route.send(&frame, self.port, &mut ctx);
                    }
                }
                LinkEvent::Sent(_) => {}
                LinkEvent::Arrived(StreamBytes { data }) => {
                    // If this fails, it's from something else that uses the same port.
                    let Ok(Frame { kind, payload, .. }) = Frame::from_bytes(&data) else { continue };
                    let route = routes.iter().find(|route| route.forward.schema.kind == kind);
                    if let Some(Route { forward, .. }) = route {
                        (forward.publish)(&ctx.bus, &Packed { schema: forward.schema, payload });
                    }
                }
                LinkEvent::Port(StreamStatus { open: now_open }) => {
                    open = now_open;
                    if !open {
                        routes.iter_mut().for_each(|route| route.latest = None);
                    }
                }
            }
        }
    }
}

/// One of the `forward`s, and where it's at.
struct Route {
    forward: Forward,
    /// Runs while it's resting.
    timer: Timer,
    /// Whether it sent something less than `every` ago.
    resting: bool,
    /// The last message that came while it was resting.
    latest: Option<Frame>,
}

impl Route {
    fn send(&mut self, frame: &Frame, port: NodeId, ctx: &mut Context<Link>) {
        send!(ctx, port, StreamBytes { data: frame.to_bytes() });
        self.resting = !self.forward.every.is_zero();
        if self.resting {
            ctx.start_once(&self.timer, self.forward.every);
        }
    }
}
