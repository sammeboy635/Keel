//! What a component reacts to: the items of its `for event in rx` loop.

use super::commands::CommandTable;
use super::handle::Handle;
use super::messages::Message;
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
    /// Each makes an event from a message, or `None` if it's for another kind of message.
    pub(crate) from_bus: Vec<fn(&Message) -> Option<E>>,
    /// The same, for everything that anyone sends.
    pub(crate) from_log: Vec<fn(&Message) -> Option<E>>,
    pub(crate) param_changed: Option<fn(&'static str) -> E>,
    pub(crate) instance: Option<fn(Handle) -> E>,
}

impl<E: Events> Subscriptions<E> {
    /// Everything that `E` subscribes to.
    pub(crate) fn new() -> Self {
        let mut subscriptions = Self {
            timed: Vec::new(),
            from_bus: Vec::new(),
            from_log: Vec::new(),
            param_changed: None,
            instance: None,
        };
        E::subscribe(&mut subscriptions);
        subscriptions
    }

    /// For an event listed with `every`, `after`, or `on`.
    pub fn timed(&mut self, when: When, event: fn() -> E) {
        self.timed.push((when, event));
    }

    /// For `Msg`, and events listed with `from bus`.
    pub fn from_bus(&mut self, event: fn(&Message) -> Option<E>) {
        self.from_bus.push(event);
    }

    /// For `Recorded`, and events listed with `from log`.
    pub fn from_log(&mut self, event: fn(&Message) -> Option<E>) {
        self.from_log.push(event);
    }

    /// For `ParamChanged`.
    pub fn param_changed(&mut self, event: fn(&'static str) -> E) {
        self.param_changed = Some(event);
    }

    /// For `Instance`.
    pub fn instance(&mut self, event: fn(Handle) -> E) {
        self.instance = Some(event);
    }
}

/// Declare what a component reacts to. Listing one of these is what makes it arrive:
///
/// - `Cmd(MyCmd)`: an operator command.
/// - `Msg(Message)`: every message from the bus, whatever its kind. To get only some, use `from bus`.
/// - `ParamChanged(&'static str)`: the name of a param that was just set. Compare it with
///   the constant that `params!` makes, such as `MyParams::baud`.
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
/// sent it.
///
/// With `from log`, it arrives with each message of that type that anyone sends, to anyone:
/// `Changed(ParamChange) from log`. It holds the same, and `change.source` is the sender's name.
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
    // The enum, one variant at a time, because `from` changes what the variant holds.
    (@enum $head:tt [$( $done:tt )*]
        { [$( $meta:tt )*] $variant:ident [$ty:ty] [from $pipe:ident] } $( $rest:tt )*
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
        $to.from_bus(|message| Some(Self::Msg(message.clone())));
    };
    (@subscribe $to:ident [ParamChanged $ty:ty]) => { $to.param_changed(Self::ParamChanged); };
    (@subscribe $to:ident [Recorded $ty:ty]) => {
        $to.from_log(|message| Some(Self::Recorded(message.clone())));
    };
    (@subscribe $to:ident [Instance $ty:ty]) => { $to.instance(Self::Instance); };
    // `Cmd`, or the component's own.
    (@subscribe $to:ident [$variant:ident $( $ty:ty )?]) => {};
    (@subscribe $to:ident [$variant:ident $ty:ty] from bus) => {
        $to.from_bus(|message| $crate::bus::Received::from_bus(message).map(Self::$variant));
    };
    (@subscribe $to:ident [$variant:ident $ty:ty] from log) => {
        $to.from_log(|message| $crate::bus::Received::from_message(message).map(Self::$variant));
    };
    (@subscribe $to:ident $variant:tt from $( $rest:tt )*) => {
        ::std::compile_error!("write it as `Ping(PingMsg) from bus` or `Ping(PingMsg) from log`");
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
