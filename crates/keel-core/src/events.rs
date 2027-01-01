//! What a component reacts to: what `ctx.next().await` gives it.

use std::any::Any;
use std::marker::PhantomData;

use super::router::{NodeId, Subscription};
use super::commands::CommandMeta;
use super::messages::{Contents, Msg, Received};
use super::when::When;

/// How the framework delivers things to a component. Implemented by `events!`.
pub trait Events: Sized + Send + 'static {
    /// Subscribes to what the events need.
    fn subscribe(to: &mut Subscriptions<Self>);
}

/// What a component's events are waiting for, and what makes each one. All but those that the
/// component sends itself.
pub struct Subscriptions<E> {
    pub(crate) timed: Vec<(When, fn() -> E)>,
    pub(crate) heard: Vec<Heard<E>>,
    /// The commands that it can be sent.
    pub(crate) commands: Vec<CommandMeta>,
}

/// Makes an event from a message, or `None` if it isn't one that the event is for.
pub(crate) type Reader<E> = Box<dyn Fn(&Msg) -> Option<E> + Send>;

/// Gets what an event hears, from the component or its params; `None` for whichever it isn't in.
pub(crate) type NodesGetter = Box<dyn Fn(&dyn Any) -> Option<Vec<Subscription>> + Send>;

/// What a param or field can be for an event to come `from` it: a `NodeId`, a `Subscription`, or a `Vec` of
/// them or of something else that has them.
#[diagnostic::on_unimplemented(
    message = "`{Self}` doesn't say which nodes to hear from",
    note = "use a `NodeId`, a `Subscription`, or a `Vec` of them, or implement `Nodes` for it"
)]
pub trait Nodes {
    /// What to hear from them. Nothing else wakes the component, and with none at all, nothing does.
    fn subscriptions(&self) -> Vec<Subscription>;
}

impl Nodes for NodeId {
    fn subscriptions(&self) -> Vec<Subscription> {
        vec![Subscription::any_from(*self)]
    }
}

impl Nodes for Subscription {
    fn subscriptions(&self) -> Vec<Subscription> {
        vec![self.clone()]
    }
}

impl<T: Nodes> Nodes for Vec<T> {
    fn subscriptions(&self) -> Vec<Subscription> {
        self.iter().flat_map(T::subscriptions).collect()
    }
}

/// An event listed with `from` or `to`.
pub(crate) struct Heard<E> {
    pub nodes: NodesGetter,
    pub event: Reader<E>,
}

impl<E: Events> Subscriptions<E> {
    /// Everything that `E` subscribes to.
    pub(crate) fn new() -> Self {
        let mut subscriptions = Self {
            timed: Vec::new(),
            heard: Vec::new(),
            commands: Vec::new(),
        };
        E::subscribe(&mut subscriptions);
        subscriptions
    }

    /// For an event listed with `every`, `after`, or `on`.
    pub fn timed(&mut self, when: When, event: fn() -> E) {
        self.timed.push((when, event));
    }

    /// For an event that holds a message, listed with nothing after it.
    fn from_anyone<R: Received>(&mut self, event: fn(R) -> E) {
        self.commands.extend(R::Contents::COMMANDS);
        self.hear(Subscription::new::<R>(), event);
    }

    /// For an event listed with `from all`.
    pub fn from_all<R: Received>(&mut self, event: fn(R) -> E) {
        self.hear(Subscription::new::<R>().all(), event);
    }

    /// For an event listed with `from` and a param or field of `P`.
    pub fn from_node<R: Received, P: 'static>(
        &mut self,
        nodes: fn(&P) -> Vec<Subscription>,
        event: fn(R) -> E,
    ) {
        self.commands.extend(R::Contents::COMMANDS);
        let nodes = move |holder: &dyn Any| {
            let nodes = nodes(holder.downcast_ref()?).into_iter();
            Some(nodes.map(|node| node.only(R::Contents::SCHEMA)).collect())
        };
        self.heard.push(Heard { nodes: Box::new(nodes), event: reader(event) });
    }

    fn hear<R: Received>(&mut self, subscription: Subscription, event: fn(R) -> E) {
        let nodes = move |_: &dyn Any| Some(vec![subscription.clone()]);
        self.heard.push(Heard { nodes: Box::new(nodes), event: reader(event) });
    }
}

fn reader<R: Received, E: 'static>(event: fn(R) -> E) -> Reader<E> {
    Box::new(move |message| message.open().map(|opened| event(R::receive(opened))))
}

/// For `events!` to tell apart what an event holds, if nothing says where it comes from. A message is
/// subscribed to, here. Anything else is the component's own event, and gets what's in `HoldsOther`. Rust
/// prefers the ones here for a type that has both.
#[doc(hidden)]
pub struct Holds<T>(PhantomData<T>);

impl<T> Holds<T> {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self(PhantomData)
    }
}

impl<T: Received> Holds<T> {
    pub fn subscribe<E: Events>(&self, to: &mut Subscriptions<E>, event: fn(T) -> E) {
        to.from_anyone(event);
    }
}

#[doc(hidden)]
pub trait HoldsOther<T> {
    fn subscribe<E: Events>(&self, _: &mut Subscriptions<E>, _: fn(T) -> E) {}
}

impl<T> HoldsOther<T> for Holds<T> {}

/// Declare what a component reacts to. Listing something here is what makes it arrive:
///
/// - `Ping(Msg<PingMsg>)`: a message that another component sends to this one, or to everyone.
/// - `Cmd(MyCmd)`: one of its commands, declared with `commands!`, from an operator or another component.
/// - `Read(Vec<u8>)` or `Stopped`: holds no message, so it's the component's own. Its sources and threads
///   send it.
///
/// With `every`, it arrives that often for as long as the component runs, first after one period:
///
/// - `Tick every 500 ms` or `Tick every 1 s`
/// - `Tick every PERIOD`: a `Duration`. Put anything longer than a path in parentheses.
/// - `Tick every MyParams.period_ms ms`: one of the component's `u32` params, in `ms` or `s`.
///   Setting it to something else starts the timer again with that. Zero stops it until then.
/// - `Tick every MyComponent.period`: a field of the component that's a `Duration`, set where it's
///   spawned.
/// - `Tick every (|p: &MyParams| ...)`: a `Duration` worked out from the params, which is kept up
///   to date in the same way.
///
/// With `after`, it arrives once, that long after the component starts: `Begin after 250 ms`. That
/// takes a number or a `Duration`, but no params.
///
/// With `on`, it arrives when one of the component's params is set: `PortChanged on MyParams.port`,
/// or `Changed on MyParams.{rate, size}` for either of them.
///
/// In a message such as `Ping(Msg<PingMsg>)`, `ping.count` is one of its fields and `ping.src` is the ID of
/// who sent it, for an answer: see [`Msg`](crate::messages::Msg). `Changed(Msg<ParamChange>)` arrives
/// whenever a param of another component is set, because that's sent to everyone. So is
/// `Started(InstanceStarted)`, for each instance that starts later. `ctx.handles` has them all.
///
/// Commands can be sent to everyone too. Then they arrive in each component that lists them.
///
/// List the type without `Msg` if it doesn't matter who sent it or when: `Ping(PingMsg)` is just
/// the contents. That's how to match on a command: `MyEvent::Cmd(MyCmd::Start) => ...`.
///
/// With `from` and one of the component's `u32` params, only messages from the node with that ID
/// arrive: `Position(Msg<GnssPosition>) from MyParams.gnss`. Setting the param to something else switches
/// to that node, and 0 hears all of them. The others don't wake the component.
///
/// If the node never changes, it can be a field of the component instead, set where it's spawned:
/// `Position(Msg<GnssPosition>) from Navigator.gnss`. To hear from several, make it a `Vec<NodeId>`.
///
/// If the types are also picked where it's spawned, make the field a `Vec<Subscription>`, and the event a
/// plain `Msg`: `Heard(Msg) from Recorder.record`, spawned with
/// `Recorder { record: vec![subscribe::<GnssPosition>().from(GNSS), subscribe::<LogPacket>()] }`. With
/// `subscribe::<Msg>()`, it hears everything, as with `from all` below.
///
/// The log and telemetry are messages to everyone too: `Imu(Msg<ImuTlm>)` hears that telemetry
/// from every other component.
///
/// With `from all`, it arrives with each message of that type that anyone sends, to anyone:
/// `Line(Msg<LogPacket>) from all`.
///
/// A plain `Msg` can be of any type, and stays packed until you `decode` it:
///
/// - `Heard(Msg)`: all that others send it or everyone, also their log lines and telemetry.
/// - `Recorded(Msg) from all`: every message, log line, and telemetry update, for recorders and
///   downlinks. Don't log or update telemetry for each one: that arrives here too, so it
///   would never end.
///
/// To stop an event listed with `every` or `after`, there's `ctx.timers.stop(MyEvent::Tick)`. With
/// `ctx.timers.reset(MyEvent::Tick)` it counts again from zero, also if it was stopped or has arrived.
#[macro_export]
macro_rules! events {
    // The component's own.
    (@subscribe $to:ident [$variant:ident]) => {};
    // A message, or else the component's own.
    (@subscribe $to:ident [$variant:ident $ty:ty]) => {{
        #[allow(unused_imports)]
        use $crate::events::HoldsOther as _;
        $crate::events::Holds::<$ty>::new().subscribe($to, Self::$variant);
    }};
    (@subscribe $to:ident [$variant:ident $ty:ty] from all) => { $to.from_all(Self::$variant); };
    (@subscribe $to:ident [$variant:ident $ty:ty] from $holder:ident . $node:ident) => {
        $to.from_node(|holder: &$holder| $crate::events::Nodes::subscriptions(&holder.$node), Self::$variant);
    };
    (@subscribe $to:ident $variant:tt to $( $rest:tt )*) => {
        ::std::compile_error!("write only `Ping(Msg<PingMsg>)`: that's what's sent to it or everyone");
    };
    (@subscribe $to:ident $variant:tt from $( $rest:tt )*) => {
        ::std::compile_error!("write `from all` or `from MyParams.node`, or only `Ping(Msg<PingMsg>)` for what's sent to it or everyone");
    };
    (@subscribe $to:ident [$variant:ident $( $ty:ty )?] $( $when:tt )+) => {
        $to.timed($crate::when!($( $when )+), || Self::$variant);
    };
    ($vis:vis enum $name:ident {
        $(
            $(#[$meta:meta])* $variant:ident $( ( $ty:ty ) )?
            $( $when:ident $time:tt $( :: $path:ident )* $( . $param:tt )? $( $unit:ident )? )?
        ),* $(,)?
    }) => {
        $vis enum $name {
            $( $(#[$meta])* $variant $( ( $ty ) )?, )*
        }

        impl $crate::events::Events for $name {
            fn subscribe(_to: &mut $crate::events::Subscriptions<Self>) {
                $( $crate::events!(@subscribe _to [$variant $( $ty )?]
                    $( $when $time $( :: $path )* $( . $param )? $( $unit )? )?); )*
            }
        }
    };
}

pub use events;
