//! A component's own events, played back at set times: one command can start a whole sequence.

use std::collections::{vec_deque, VecDeque};
use std::time::Duration;

use super::timer::Timer;

/// Events and when each is due, counted from the start. Declare it with `timetable!`, or build it
/// with `new` if the times or the number of events aren't fixed.
pub struct Timetable<E>(pub(super) VecDeque<(Duration, E)>);

impl<E> Timetable<E> {
    /// Puts `events` in order of time. Those with the same time stay in the order given.
    pub fn new(mut events: Vec<(Duration, E)>) -> Self {
        events.sort_by_key(|(at, _)| *at);
        Self(events.into())
    }
}

/// Its events in order, each with its time.
impl<E> IntoIterator for Timetable<E> {
    type Item = (Duration, E);
    type IntoIter = vec_deque::IntoIter<(Duration, E)>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

/// Declare a `Timetable`: when each event is due, in `ms` or `s` from the start.
///
/// ```ignore
/// let demo = timetable! {
///     0 ms => MyEvent::Cmd(MyCmd::Start),
///     500 ms => MyEvent::Beep,
///     10 s => MyEvent::Cmd(MyCmd::Stop),
/// };
/// ```
#[macro_export]
macro_rules! timetable {
    ($( $time:literal $unit:ident => $event:expr ),* $(,)?) => {
        $crate::sequence::Timetable::new(::std::vec![
            $( ($crate::when!(@time $time $unit), $event) ),*
        ])
    };
}

pub use timetable;

/// Plays timetables, one at a time. Created with `Context::sequence`; use it with that `Context`:
/// `play`, `cancel`, and `is_playing`.
#[derive(Debug)]
pub struct Sequence(pub(super) Timer);
