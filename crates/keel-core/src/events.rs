//! What a component reacts to: what `ctx.next().await` gives it.

use std::any::Any;
use std::marker::PhantomData;

use super::bus::{is_keels, is_tlm, Audience, NodeId, Subscription};
use super::commands::CommandMeta;
use super::handle::Handle;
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
    pub(crate) instance: Option<fn(Handle) -> E>,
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
            instance: None,
            commands: Vec::new(),
        };
        E::subscribe(&mut subscriptions);
        subscriptions
    }

    /// For an event listed with `every`, `after`, or `on`.
    pub fn timed(&mut self, when: When, event: fn() -> E) {
        self.timed.push((when, event));
    }

    /// For an event listed with `from bus`.
    pub fn from_bus<R: Received>(&mut self, event: fn(R) -> E) {
        self.commands.extend(R::Contents::COMMANDS);
        self.hear(Audience::Bus, event);
    }

    /// For an event listed with `to self`.
    pub fn to_self<R: Received>(&mut self, event: fn(R) -> E) {
        const { assert!(!is_tlm(R::Contents::SCHEMA), "telemetry is sent to everyone: use `from bus`") };
        const { assert!(!is_keels(R::Contents::SCHEMA), "keel sends these to everyone: use `from bus`") };
        self.commands.extend(R::Contents::COMMANDS);
        self.hear(Audience::Itself, event);
    }

    /// For an event listed with `from all`.
    pub fn from_all<R: Received>(&mut self, event: fn(R) -> E) {
        self.hear(Audience::All, event);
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

    fn hear<R: Received>(&mut self, to: Audience, event: fn(R) -> E) {
        let nodes = move |_: &dyn Any| Some(vec![Subscription::new::<R>(to)]);
        self.heard.push(Heard { nodes: Box::new(nodes), event: reader(event) });
    }

    /// For `Instance`.
    pub fn instance(&mut self, event: fn(Handle) -> E) {
        self.instance = Some(event);
    }
}

fn reader<R: Received, E: 'static>(event: fn(R) -> E) -> Reader<E> {
    Box::new(move |message| message.open().map(|opened| event(R::receive(opened))))
}

/// For `events!` to check what one of a component's own events holds. Most types aren't a message, so
/// they get the answer from `HoldsOther`. Rust prefers the one here for those that are.
#[doc(hidden)]
pub struct Own<T>(PhantomData<T>);

impl<T: Received> Own<T> {
    pub const HOLDS_COMMANDS: bool = !T::Contents::COMMANDS.is_empty();
}

#[doc(hidden)]
pub trait HoldsOther {
    const HOLDS_COMMANDS: bool = false;
}

impl<T> HoldsOther for Own<T> {}

/// Declare what a component reacts to. Listing one of these is what makes it arrive:
///
/// - `Cmd(MyCmd) to self`: one of its commands, declared with `commands!`.
/// - `Instance(Handle)`: every other instance, once each, including ones started later. For
///   features that work on all of them, such as health.
///
/// Any other variant is the component's own. It can't hold commands, so forgetting `to self` doesn't
/// compile. With `every`, it arrives that often for as long as
/// the component runs, first after one period:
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
/// With `from bus`, it arrives with each message of that type: `Ping(Msg<PingMsg>) from bus`. Then
/// `ping.count` is one of its fields and `ping.src` is who sent it, whose name is `ping.source`: see
/// [`Msg`](crate::messages::Msg). `Changed(Msg<ParamChange>) from bus` arrives whenever a
/// param of another component is set, because that's sent to everyone.
///
/// That includes messages sent to everyone. With `to self`, only those sent to this component's own ID
/// arrive: `Received(Msg<StreamBytes>) to self`.
///
/// List the type without `Msg` if it doesn't matter who sent it or when: `Ping(PingMsg) from bus` is just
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
/// The log and telemetry are messages to everyone too: `Imu(Msg<ImuTlm>) from bus` hears that telemetry
/// from every other component.
///
/// With `from all`, it arrives with each message of that type that anyone sends, to anyone:
/// `Line(Msg<LogPacket>) from all`.
///
/// A plain `Msg` can be of any type, and stays packed until you `decode` it:
///
/// - `Heard(Msg) from bus`: all that others send it or everyone, also their log lines and telemetry.
/// - `Recorded(Msg) from all`: every bus message, log line, and telemetry update, for recorders and
///   downlinks. Don't log or update telemetry for each one: that arrives here too, so it
///   would never end.
///
/// For a timer that the component itself starts and stops, list just `Tick` and use
/// `ctx.timer(|| MyEvent::Tick)`.
#[macro_export]
macro_rules! events {
    (@subscribe $to:ident [Instance $ty:ty]) => { $to.instance(Self::Instance); };
    // The component's own.
    (@subscribe $to:ident [$variant:ident]) => {};
    (@subscribe $to:ident [$variant:ident $ty:ty]) => {
        const _: () = {
            #[allow(unused_imports)]
            use $crate::events::HoldsOther as _;
            ::std::assert!(
                !$crate::events::Own::<$ty>::HOLDS_COMMANDS,
                ::std::concat!(
                    "no commands would arrive as `", stringify!($variant), "`: add `to self` after it"
                )
            );
        };
    };
    (@subscribe $to:ident [$variant:ident $ty:ty] from bus) => { $to.from_bus(Self::$variant); };
    (@subscribe $to:ident [$variant:ident $ty:ty] from all) => { $to.from_all(Self::$variant); };
    (@subscribe $to:ident [$variant:ident $ty:ty] to self) => { $to.to_self(Self::$variant); };
    (@subscribe $to:ident [$variant:ident $ty:ty] from $holder:ident . $node:ident) => {
        $to.from_node(|holder: &$holder| $crate::events::Nodes::subscriptions(&holder.$node), Self::$variant);
    };
    (@subscribe $to:ident $variant:tt to $( $rest:tt )*) => {
        ::std::compile_error!("write it as `Ping(Msg<PingMsg>) to self`");
    };
    (@subscribe $to:ident $variant:tt from $( $rest:tt )*) => {
        ::std::compile_error!("write it as `Ping(Msg<PingMsg>) from bus`, `from all`, or `from MyParams.node`");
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
