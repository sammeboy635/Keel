//! A component's own events, played back at set times: one command can start a whole sequence.

use std::cell::RefCell;
use std::collections::{vec_deque, VecDeque};
use std::rc::Rc;
use std::time::Duration;

use super::timer::{Timer, Timers};

/// Events and when each is due, counted from the start. Declare it with `timetable!`, or build it
/// with `new` if the times or the number of events aren't fixed.
pub struct Timetable<E>(VecDeque<(Duration, E)>);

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

/// Plays timetables, one at a time. Created with `Context::sequence`; dropping it cancels it.
///
/// Each event arrives in the component's inbox when it's due, like a timer's, and the component
/// handles its other events in between. The time between two events counts from when the first
/// was handed over, so they're never closer together than the timetable says. If the component is
/// busy, the rest of the sequence is late instead.
#[must_use = "dropping a sequence cancels it"]
pub struct Sequence<E> {
    /// Fires when the first of `left` is due.
    timer: Timer,
    /// The events that haven't been handed over yet. Shared with what `timer` runs.
    left: Rc<RefCell<Timetable<E>>>,
}

impl<E: 'static> Sequence<E> {
    pub(super) fn new(timers: &Timers<E>) -> Self {
        let left = Rc::new(RefCell::new(Timetable::new(Vec::new())));
        let shared = left.clone();
        // Takes the event that's due, and sets the timer for the one after it.
        let timer = timers.add(move |timer| {
            let mut left = shared.borrow_mut();
            let (at, event) = left.0.pop_front()?;
            if let Some((next, _)) = left.0.front() {
                timer.start_once(next.saturating_sub(at));
            }
            Some(event)
        });
        Self { timer, left }
    }

    /// Plays `timetable` from its beginning, in place of whatever was left of the last one.
    pub fn start(&self, timetable: Timetable<E>) {
        self.stop();
        let first = timetable.0.front().map(|(at, _)| *at);
        self.left.replace(timetable);
        if let Some(at) = first {
            self.timer.start_once(at);
        }
    }

    /// Discards the events that are left. None arrive after this.
    pub fn stop(&self) {
        self.timer.stop();
        self.left.borrow_mut().0.clear();
    }

    /// Whether there are events that haven't been handed over yet.
    pub fn is_running(&self) -> bool {
        !self.left.borrow().0.is_empty()
    }
}
