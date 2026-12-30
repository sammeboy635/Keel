//! What a component reacts to: what `ctx.next().await` gives it.

use std::any::Any;

use super::bus::{NodeId, ALL_NODES, KEEL_KINDS};
use super::commands::CommandTable;
use super::handle::Handle;
use super::messages::{Message, ProtoMessage, To};
use super::params::ParamChange;
use super::when::When;

/// Whether a message was sent to one node instead of to all of them. A component only gets its own and
/// those for everyone, so then it was sent to this component.
pub fn is_to_one(message: &Message) -> bool {
    matches!(message.to, To::Node(id) if id != ALL_NODES)
}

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
    /// Each makes an event from a message, or `None` if it's for another kind of message.
    pub(crate) from_bus: Vec<fn(&Message) -> Option<E>>,
    /// The same, for those that only want to hear from one node.
    pub(crate) from_node: Vec<FromNode<E>>,
    /// Whether any of those is for param changes.
    pub(crate) hears_params: bool,
    /// Whether any of `from_bus` is listed with `to self`.
    pub(crate) to_self: bool,
    /// The same as `from_bus`, for everything that anyone sends.
    pub(crate) from_log: Vec<fn(&Message) -> Option<E>>,
    pub(crate) instance: Option<fn(Handle) -> E>,
}

/// Gets a node from the params or the component; `None` for whichever it isn't in.
pub(crate) type NodeGetter = Box<dyn Fn(&dyn Any) -> Option<NodeId> + Send>;

/// An event listed with `from` and one of the component's params or fields.
pub(crate) struct FromNode<E> {
    pub node: NodeGetter,
    pub event: fn(&Message) -> Option<E>,
}

impl<E: Events> Subscriptions<E> {
    /// Everything that `E` subscribes to.
    pub(crate) fn new() -> Self {
        let mut subscriptions = Self {
            timed: Vec::new(),
            from_bus: Vec::new(),
            from_node: Vec::new(),
            hears_params: false,
            to_self: false,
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

    /// For `Msg`.
    pub fn every_message(&mut self, event: fn(&Message) -> Option<E>) {
        self.from_bus.push(event);
    }

    /// For an event listed with `from bus`, which holds an `M`.
    pub fn from_bus<M: ProtoMessage>(&mut self, event: fn(&Message) -> Option<E>) {
        self.hears::<M>();
        self.from_bus.push(event);
    }

    /// For an event listed with `to self`, which holds an `M`. `event` also has to check
    /// `is_to_one`.
    pub fn to_self<M: ProtoMessage>(&mut self, event: fn(&Message) -> Option<E>) {
        const { assert!(M::KIND < KEEL_KINDS, "keel sends these to everyone: use `from bus`") };
        self.from_bus::<M>(event);
        self.to_self = true;
    }

    /// For an event that holds an `M`, listed with `from` and a param or field of `P`.
    pub fn from_node<M: ProtoMessage, P: 'static>(
        &mut self,
        node: fn(&P) -> NodeId,
        event: fn(&Message) -> Option<E>,
    ) {
        self.hears::<M>();
        let node = Box::new(move |holder: &dyn Any| holder.downcast_ref().map(node));
        self.from_node.push(FromNode { node, event });
    }

    fn hears<M: ProtoMessage>(&mut self) {
        const { assert!(M::KIND != 0, "messages of kind 0 aren't sent on the bus") };
        self.hears_params |= M::KIND == ParamChange::KIND;
    }

    /// For `Recorded`, and events listed with `from log`.
    pub fn from_log(&mut self, event: fn(&Message) -> Option<E>) {
        self.from_log.push(event);
    }

    /// For `Instance`.
    pub fn instance(&mut self, event: fn(Handle) -> E) {
        self.instance = Some(event);
    }
}

/// Declare what a component reacts to. Listing one of these is what makes it arrive:
///
/// - `Cmd(MyCmd)`: an operator command.
/// - `Msg(Message)`: every message that others send it over the bus, whatever its kind. To get only
///   some, use `from bus`. Param changes aren't included.
/// - `Recorded(Message)`: every bus message, log line, telemetry update, and param change,
///   for recorders and downlinks. Don't log or update telemetry for each one: that arrives
///   here too, so it would never end. To get only some, use `from log`.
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
/// With `from bus`, it arrives with each message of that type: `Ping(PingMsg) from bus`. It holds a
/// [`Received`](crate::bus::Received), so `ping.count` is the message's field and `ping.src` is who
/// sent it, whose name is `ping.source`. `Changed(ParamChange) from bus` arrives whenever a param of
/// any component is set.
///
/// That includes messages sent to everyone. With `to self`, only those sent to this component's own ID
/// arrive: `Received(StreamBytes) to self`. A component that lists this can't be on node 0.
///
/// With `from` and one of the component's `u32` params, only messages from the node with that ID
/// arrive: `Position(GnssPosition) from MyParams.gnss`. Setting the param to something else switches
/// to that node, and 0 hears all of them. The others don't wake the component.
///
/// If the node never changes, it can be a field of the component instead, set where it's spawned:
/// `Position(GnssPosition) from Navigator.gnss`.
///
/// With `from log`, it arrives with each message of that type that anyone sends, to anyone:
/// `Line(LogPacket) from log`. It holds the same.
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
    // The enum, one variant at a time, because `from` and `to self` change what the variant holds.
    (@enum $head:tt [$( $done:tt )*]
        { [$( $meta:tt )*] $variant:ident [$ty:ty] [from $( $whom:tt )+] } $( $rest:tt )*
    ) => {
        $crate::events!(@enum $head
            [$( $done )* $( $meta )* $variant($crate::bus::Received<$ty>),] $( $rest )*);
    };
    (@enum $head:tt [$( $done:tt )*]
        { [$( $meta:tt )*] $variant:ident [$ty:ty] [to self] } $( $rest:tt )*
    ) => {
        $crate::events!(@enum $head
            [$( $done )* $( $meta )* $variant($crate::bus::Received<$ty>),] $( $rest )*);
    };
    (@enum $head:tt [$( $done:tt )*]
        { [$( $meta:tt )*] $variant:ident [$( $ty:ty )?] $when:tt } $( $rest:tt )*
    ) => {
        $crate::events!(@enum $head
            [$( $done )* $( $meta )* $variant $( ( $ty ) )?,] $( $rest )*);
    };
    (@enum [$vis:vis $name:ident] [$( $done:tt )*]) => {
        $vis enum $name { $( $done )* }
    };
    (@subscribe $to:ident [Msg $ty:ty]) => {
        $to.every_message(|message| {
            matches!(message.to, $crate::messages::To::Node(_)).then(|| Self::Msg(message.clone()))
        });
    };
    (@subscribe $to:ident [Recorded $ty:ty]) => {
        $to.from_log(|message| Some(Self::Recorded(message.clone())));
    };
    (@subscribe $to:ident [Instance $ty:ty]) => { $to.instance(Self::Instance); };
    // `Cmd`, or the component's own.
    (@subscribe $to:ident [$variant:ident $( $ty:ty )?]) => {};
    (@subscribe $to:ident [$variant:ident $ty:ty] from bus) => {
        $to.from_bus::<$ty>(|message| {
            $crate::bus::Received::from_message(message).map(Self::$variant)
        });
    };
    (@subscribe $to:ident [$variant:ident $ty:ty] to self) => {
        $to.to_self::<$ty>(|message| {
            if !$crate::events::is_to_one(message) {
                return None;
            }
            $crate::bus::Received::from_message(message).map(Self::$variant)
        });
    };
    (@subscribe $to:ident $variant:tt to $( $rest:tt )*) => {
        ::std::compile_error!("write it as `Ping(PingMsg) to self`");
    };
    (@subscribe $to:ident [$variant:ident $ty:ty] from log) => {
        $to.from_log(|message| $crate::bus::Received::from_message(message).map(Self::$variant));
    };
    (@subscribe $to:ident [$variant:ident $ty:ty] from $holder:ident . $node:ident) => {
        $to.from_node::<$ty, $holder>(
            |holder| holder.$node,
            |message| $crate::bus::Received::from_message(message).map(Self::$variant),
        );
    };
    (@subscribe $to:ident $variant:tt from $( $rest:tt )*) => {
        ::std::compile_error!("write it as `Ping(PingMsg) from bus`, `from log`, or `from MyParams.node`");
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
        $crate::events!(@enum [$vis $name] [] $( {
            [$( #[$meta] )*] $variant [$( $ty )?]
            [$( $when $time $( :: $path )* $( . $param )? $( $unit )? )?]
        } )*);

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
