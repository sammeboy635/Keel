//! A component's own events, played back at set times: one command can start a whole sequence.

use std::cell::RefCell;
use std::collections::{vec_deque, VecDeque};
use std::rc::{Rc, Weak};
use std::time::Duration;

use super::timer::Timer;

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
    (@time $time:literal ms) => { ::std::time::Duration::from_millis($time) };
    (@time $time:literal s) => { ::std::time::Duration::from_secs($time) };
    ($( $time:literal $unit:ident => $event:expr ),* $(,)?) => {
        $crate::sequence::Timetable::new(::std::vec![
            $( ($crate::timetable!(@time $time $unit), $event) ),*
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
pub struct Sequence<E>(Rc<Track<E>>);

impl<E> Sequence<E> {
    /// Plays `timetable` from its beginning, in place of whatever was left of the last one.
    pub fn start(&self, timetable: Timetable<E>) {
        self.stop();
        let first = timetable.0.front().map(|(at, _)| *at);
        self.0.left.replace(timetable.0);
        if let Some(at) = first {
            self.0.timer.start_once(at);
        }
    }

    /// Discards the events that are left. None arrive after this.
    pub fn stop(&self) {
        self.0.timer.stop();
        self.0.left.take();
    }

    /// Whether there are events that haven't been handed over yet.
    pub fn is_running(&self) -> bool {
        !self.0.left.borrow().is_empty()
    }
}

/// What a `Sequence` shares with the inbox. Both stay on the component's thread.
struct Track<E> {
    /// Fires when the first of `left` is due.
    timer: Timer,
    left: RefCell<VecDeque<(Duration, E)>>,
}

/// Every sequence of one instance, for its inbox.
pub(super) struct Sequences<E>(RefCell<Vec<Weak<Track<E>>>>);

impl<E> Sequences<E> {
    pub(super) fn new() -> Self {
        Self(RefCell::new(Vec::new()))
    }

    /// Makes a sequence that `timer` drives.
    pub(super) fn add(&self, timer: Timer) -> Sequence<E> {
        let track = Rc::new(Track { timer, left: RefCell::default() });
        let mut tracks = self.0.borrow_mut();
        tracks.retain(|other| other.strong_count() > 0);
        tracks.push(Rc::downgrade(&track));
        Sequence(track)
    }

    /// Call this when a sequence's timer has fired. Takes the event that's due, and sets the timer
    /// for the one after it.
    pub(super) fn next(&self, timer: u32) -> Option<E> {
        let tracks = self.0.borrow();
        let track = tracks.iter().filter_map(Weak::upgrade).find(|t| t.timer.number() == timer)?;
        let mut left = track.left.borrow_mut();
        let (at, event) = left.pop_front()?;
        if let Some((next, _)) = left.front() {
            track.timer.start_once(next.saturating_sub(at));
        }
        Some(event)
    }
}
