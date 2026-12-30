//! What a component reacts to: what `ctx.next().await` gives it.

use std::any::Any;

use super::bus::{is_keels, is_kept, NodeId, ALL_NODES};
use super::commands::CommandTable;
use super::handle::Handle;
use super::messages::{Contents, Msg, To};
use super::when::When;

/// How the framework delivers things to a component. Implemented by `events!`.
pub trait Events: Sized + Send + 'static {
    /// What `Cmd` holds, declared with `commands!`. `Infallible` if the component has no commands.
    type Command: CommandTable;

    /// Makes a `Cmd`.
    fn command(cmd: Self::Command) -> Self;

    /// Subscribes to what every other event needs.
    fn subscribe(to: &mut Subscriptions<Self>);
}

/// What a component's events are waiting for, and what makes each one. All but `Cmd`, and those the
/// component sends itself.
pub struct Subscriptions<E> {
    pub(crate) timed: Vec<(When, fn() -> E)>,
    pub(crate) from_bus: Vec<Reader<E>>,
    /// The same, for those that only want to hear from one node.
    pub(crate) from_node: Vec<FromNode<E>>,
    /// Whether any of those is for param changes.
    pub(crate) hears_params: bool,
    /// The same as `from_bus`, for everything that anyone sends.
    pub(crate) from_log: Vec<Reader<E>>,
    pub(crate) instance: Option<fn(Handle) -> E>,
}

/// Makes an event from a message, or `None` if it isn't one that the event is for.
pub(crate) type Reader<E> = Box<dyn Fn(&Msg) -> Option<E> + Send>;

/// Gets a node from the params or the component; `None` for whichever it isn't in.
pub(crate) type NodeGetter = Box<dyn Fn(&dyn Any) -> Option<NodeId> + Send>;

/// An event listed with `from` and one of the component's params or fields.
pub(crate) struct FromNode<E> {
    pub node: NodeGetter,
    pub event: Reader<E>,
}

impl<E: Events> Subscriptions<E> {
    /// Everything that `E` subscribes to.
    pub(crate) fn new() -> Self {
        let mut subscriptions = Self {
            timed: Vec::new(),
            from_bus: Vec::new(),
            from_node: Vec::new(),
            hears_params: false,
            from_log: Vec::new(),
            instance: None,
        };
        E::subscribe(&mut subscriptions);
        subscriptions
    }

    /// For an event listed with `every`, `after`, or `on`.
    pub fn timed(&mut self, when: When, event: fn() -> E) {
        self.timed.push((when, event));
    }

    /// For an event listed with `from bus`.
    pub fn from_bus<M: Contents>(&mut self, event: fn(Msg<M>) -> E) {
        self.hears::<M>();
        self.from_bus.push(reader(event));
    }

    /// For an event listed with `to self`.
    pub fn to_self<M: Contents>(&mut self, event: fn(Msg<M>) -> E) {
        const { assert!(!is_kept(M::KIND), "messages of kind 0 aren't sent on the bus") };
        const { assert!(!is_keels(M::KIND), "keel sends these to everyone: use `from bus`") };
        let read = reader(event);
        self.from_bus.push(Box::new(move |message| {
            // It only gets its own and those for everyone.
            let to_everyone = matches!(message.to, To::Node(ALL_NODES) | To::Param);
            if to_everyone { None } else { read(message) }
        }));
    }

    /// For an event listed with `from` and a param or field of `P`.
    pub fn from_node<M: Contents, P: 'static>(
        &mut self,
        node: fn(&P) -> NodeId,
        event: fn(Msg<M>) -> E,
    ) {
        self.hears::<M>();
        let node = Box::new(move |holder: &dyn Any| holder.downcast_ref().map(node));
        self.from_node.push(FromNode { node, event: reader(event) });
    }

    fn hears<M: Contents>(&mut self) {
        const { assert!(!is_kept(M::KIND), "messages of kind 0 aren't sent on the bus") };
        self.hears_params |= M::KIND.is_none() || is_keels(M::KIND);
    }

    /// For an event listed with `from log`.
    pub fn from_log<M: Contents>(&mut self, event: fn(Msg<M>) -> E) {
        self.from_log.push(reader(event));
    }

    /// For `Instance`.
    pub fn instance(&mut self, event: fn(Handle) -> E) {
        self.instance = Some(event);
    }
}

fn reader<M: Contents, E: 'static>(event: fn(Msg<M>) -> E) -> Reader<E> {
    Box::new(move |message| message.open().map(event))
}

/// Declare what a component reacts to. Listing one of these is what makes it arrive:
///
/// - `Cmd(MyCmd)`: an operator command.
/// - `Instance(Handle)`: every other instance, once each, including ones started later. For
///   features that work on all of them, such as health.
///
/// Any other variant is the component's own. With `every`, it arrives that often for as long as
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
/// param of any component is set.
///
/// That includes messages sent to everyone. With `to self`, only those sent to this component's own ID
/// arrive: `Received(Msg<StreamBytes>) to self`.
///
/// With `from` and one of the component's `u32` params, only messages from the node with that ID
/// arrive: `Position(Msg<GnssPosition>) from MyParams.gnss`. Setting the param to something else switches
/// to that node, and 0 hears all of them. The others don't wake the component.
///
/// If the node never changes, it can be a field of the component instead, set where it's spawned:
/// `Position(Msg<GnssPosition>) from Navigator.gnss`.
///
/// With `from log`, it arrives with each message of that type that anyone sends, to anyone:
/// `Line(Msg<LogPacket>) from log`.
///
/// A plain `Msg` can be of any type, and stays packed until you `decode` it:
///
/// - `Heard(Msg) from bus`: all that others send it, and every param change.
/// - `Recorded(Msg) from log`: every bus message, log line, telemetry update, and param change, for
///   recorders and downlinks. Don't log or update telemetry for each one: that arrives here too, so it
///   would never end.
///
/// For a timer that the component itself starts and stops, list just `Tick` and use
/// `ctx.timer(|| MyEvent::Tick)`.
#[macro_export]
macro_rules! events {
    // Looks for `Cmd` among the variants, because `Events` needs a type either way.
    (@command [Cmd $ty:ty] $( $rest:tt )*) => {
        type Command = $ty;
        fn command(cmd: $ty) -> Self { Self::Cmd(cmd) }
    };
    (@command [$( $other:tt )+] $( $rest:tt )*) => { $crate::events!(@command $( $rest )*); };
    (@command) => {
        type Command = ::std::convert::Infallible;
        fn command(cmd: ::std::convert::Infallible) -> Self { match cmd {} }
    };
    (@subscribe $to:ident [Instance $ty:ty]) => { $to.instance(Self::Instance); };
    // `Cmd`, or the component's own.
    (@subscribe $to:ident [$variant:ident $( $ty:ty )?]) => {};
    (@subscribe $to:ident [$variant:ident $ty:ty] from bus) => { $to.from_bus(Self::$variant); };
    (@subscribe $to:ident [$variant:ident $ty:ty] from log) => { $to.from_log(Self::$variant); };
    (@subscribe $to:ident [$variant:ident $ty:ty] to self) => { $to.to_self(Self::$variant); };
    (@subscribe $to:ident [$variant:ident $ty:ty] from $holder:ident . $node:ident) => {
        $to.from_node(|holder: &$holder| holder.$node, Self::$variant);
    };
    (@subscribe $to:ident $variant:tt to $( $rest:tt )*) => {
        ::std::compile_error!("write it as `Ping(Msg<PingMsg>) to self`");
    };
    (@subscribe $to:ident $variant:tt from $( $rest:tt )*) => {
        ::std::compile_error!("write it as `Ping(Msg<PingMsg>) from bus`, `from log`, or `from MyParams.node`");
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
            $crate::events!(@command $( [$variant $( $ty )?] )*);

            fn subscribe(_to: &mut $crate::events::Subscriptions<Self>) {
                $( $crate::events!(@subscribe _to [$variant $( $ty )?]
                    $( $when $time $( :: $path )* $( . $param )? $( $unit )? )?); )*
            }
        }
    };
}

pub use events;
