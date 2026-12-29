//! What a component reacts to: the items of its `for event in rx` loop.

use super::bus::Frame;
use super::commands::CommandTable;
use super::handle::Handle;
use super::log::Recorded;

/// How the framework delivers things to a component. Implemented by `events!`; `None` means
/// the component didn't list that kind of event.
pub trait Events: Sized + Send + 'static {
    /// What `Cmd` holds, declared with `commands!`.
    type Command: CommandTable;
    /// Whether the component wants everything the log records.
    const RECORDS: bool = false;
    /// Whether the component wants a handle to every other instance.
    const REACHES: bool = false;

    /// Makes a `Cmd`.
    fn command(cmd: Self::Command) -> Self;

    /// Makes a `Msg`.
    fn message(_: Frame) -> Option<Self> {
        None
    }

    /// Makes a `Recorded`.
    fn recorded(_: Recorded) -> Option<Self> {
        None
    }

    /// Makes an `Instance`.
    fn instance(_: Handle) -> Option<Self> {
        None
    }

    /// Makes a `ParamChanged`.
    fn param_changed(_: &'static str) -> Option<Self> {
        None
    }
}

/// Declare what a component reacts to. Listing one of these is what makes it arrive:
///
/// - `Cmd(MyCmd)`: an operator command. Required.
/// - `Msg(Frame)`: a message from the bus. Ignore kinds you don't handle: anyone can broadcast.
/// - `ParamChanged(&'static str)`: the name of a param that was just set. Compare it with
///   the constant that `params!` makes, such as `MyParams::baud`.
/// - `Recorded(Recorded)`: every bus message, log line, telemetry update, and param change,
///   for recorders and downlinks. Don't log or update telemetry for each one: that arrives
///   here too, so it would never end.
/// - `Instance(Handle)`: every other instance, once each, including ones started later. For
///   features that work on all of them, such as health.
///
/// Any other variant is the component's own, usually for a timer: `ctx.timer(|| MyEvent::Tick)`.
#[macro_export]
macro_rules! events {
    (@deliver Cmd $ty:ty) => {
        type Command = $ty;
        fn command(cmd: $ty) -> Self { Self::Cmd(cmd) }
    };
    (@deliver Msg $ty:ty) => {
        fn message(frame: $ty) -> Option<Self> { Some(Self::Msg(frame)) }
    };
    (@deliver ParamChanged $ty:ty) => {
        fn param_changed(name: $ty) -> Option<Self> { Some(Self::ParamChanged(name)) }
    };
    (@deliver Recorded $ty:ty) => {
        const RECORDS: bool = true;
        fn recorded(item: $ty) -> Option<Self> { Some(Self::Recorded(item)) }
    };
    (@deliver Instance $ty:ty) => {
        const REACHES: bool = true;
        fn instance(handle: $ty) -> Option<Self> { Some(Self::Instance(handle)) }
    };
    (@deliver $own:ident $( $ty:ty )?) => {};
    ($vis:vis enum $name:ident {
        $( $(#[$meta:meta])* $variant:ident $( ( $ty:ty ) )? ),* $(,)?
    }) => {
        $vis enum $name {
            $( $(#[$meta])* $variant $( ( $ty ) )?, )*
        }

        impl $crate::events::Events for $name {
            $( $crate::events!(@deliver $variant $( $ty )?); )*
        }
    };
}

pub use events;
