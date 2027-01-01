//! Timers that arrive as ordinary events, so components never sleep or poll.
//!
//! Each component's `Context` keeps its own, and tells the hub when the next one is due.

use std::collections::VecDeque;
use std::mem;
use std::time::Duration;

use super::clock::Time;
use super::sequence::{Sequence, Timetable};

/// The least time between two warnings about the same timer, so that they don't flood the log.
const WARN_EVERY: Duration = Duration::from_secs(10);

/// Every timer and sequence of one instance, `ctx.timers`.
///
/// The timers are the events listed with `every` and `after`, and run from the start. `stop` and `reset` take
/// such an event, to say which one: `ctx.timers.stop(MyEvent::Tick)`.
pub struct Timers<E> {
    entries: Vec<Entry<E>>,
    time: Time,
}

/// An event that's due.
pub(super) struct Due<E> {
    pub event: E,
    /// What to log about it, if it's too late.
    pub warning: Option<String>,
}

struct Entry<E> {
    gives: Gives<E>,
    /// When it fires next; `None` while idle.
    due: Option<Duration>,
    /// The latest time it was started with, and whether it repeats.
    latest: Option<(Duration, bool)>,
    /// Whether the component stopped it. Then a new period doesn't start it again.
    stopped: bool,
    /// Periods missed since the last warning, and when that was.
    missed: u128,
    warned: Option<Duration>,
}

/// What the component gets when an entry is due.
enum Gives<E> {
    /// What this makes.
    Event(fn() -> E),
    /// The first of these, which are the rest of a timetable.
    Sequence(VecDeque<(Duration, E)>),
}

impl<E> Timers<E> {
    pub(super) fn new(time: Time) -> Self {
        Self { entries: Vec::new(), time }
    }

    /// Creates an idle timer that gives the component `event()` when it fires, and says which one it is.
    pub(super) fn add(&mut self, event: fn() -> E) -> usize {
        self.add_entry(Gives::Event(event))
    }

    /// Creates an idle `Sequence`, which plays a `timetable!`.
    pub fn add_sequence(&mut self) -> Sequence {
        Sequence(self.add_entry(Gives::Sequence(VecDeque::new())))
    }

    fn add_entry(&mut self, gives: Gives<E>) -> usize {
        self.entries.push(Entry { gives, due: None, latest: None, stopped: false, missed: 0, warned: None });
        self.entries.len() - 1
    }

    /// Fires repeatedly, first after one `period`. A zero period turns the timer off.
    pub(super) fn start(&mut self, timer: usize, period: Duration) {
        self.set(timer, period, true);
    }

    /// Fires once, after `delay`. Zero fires right away.
    pub(super) fn start_once(&mut self, timer: usize, delay: Duration) {
        self.set(timer, delay, false);
    }

    /// Counts again from zero until `event`, which is listed with `every` or `after`. That also starts one
    /// that was stopped, or that has fired. Nothing arrives from before this.
    ///
    /// Panics if `event` isn't listed with either.
    #[track_caller]
    pub fn reset(&mut self, event: E) {
        let timer = self.find(event);
        self.entries[timer].stopped = false;
        if let Some((time, repeats)) = self.entries[timer].latest {
            self.set(timer, time, repeats);
        }
    }

    /// From now on `event`, which is listed with `every` or `after`, doesn't arrive until it's `reset`.
    ///
    /// Panics if `event` isn't listed with either.
    #[track_caller]
    pub fn stop(&mut self, event: E) {
        let timer = self.find(event);
        self.entries[timer].stopped = true;
        self.entries[timer].due = None;
    }

    /// The timer that gives this kind of event.
    #[track_caller]
    fn find(&self, event: E) -> usize {
        let kind = mem::discriminant(&event);
        let gives_it = |entry: &Entry<E>| match &entry.gives {
            Gives::Event(make) => mem::discriminant(&make()) == kind,
            Gives::Sequence(_) => false,
        };
        let found = self.entries.iter().position(gives_it);
        found.expect("only an event listed with `every` or `after` has a timer")
    }

    fn set(&mut self, timer: usize, time: Duration, repeats: bool) {
        let now = self.time.now();
        let entry = &mut self.entries[timer];
        let is_off = entry.stopped || (repeats && time.is_zero());
        entry.latest = Some((time, repeats));
        entry.due = if is_off { None } else { now.checked_add(time) };
    }

    /// Plays `timetable` from its beginning, in place of whatever was left of the last one. Each event
    /// arrives when it's due, and the component handles its other events in between.
    ///
    /// The time between two events counts from when the first was handed over, so they're never closer
    /// together than the timetable says. If the component is busy, the rest is late instead.
    pub fn play(&mut self, sequence: &Sequence, timetable: Timetable<E>) {
        let now = self.time.now();
        let entry = &mut self.entries[sequence.0];
        entry.due = timetable.0.front().and_then(|(at, _)| now.checked_add(*at));
        entry.gives = Gives::Sequence(timetable.0);
    }

    /// Discards the events that are left. None arrive after this.
    pub fn cancel(&mut self, sequence: &Sequence) {
        self.play(sequence, Timetable(VecDeque::new()));
    }

    /// Whether there are events that haven't been handed over yet.
    pub fn is_playing(&self, sequence: &Sequence) -> bool {
        match &self.entries[sequence.0].gives {
            Gives::Sequence(left) => !left.is_empty(),
            Gives::Event(_) => false,
        }
    }

    /// When the next one is due.
    pub(super) fn next_due(&self) -> Option<Duration> {
        self.entries.iter().filter_map(|entry| entry.due).min()
    }

    /// The event of the one that has been due the longest, if any is.
    pub(super) fn take_due(&mut self) -> Option<Due<E>> {
        let now = self.time.now();
        let is_due = |entry: &&mut Entry<E>| entry.due.is_some_and(|due| due <= now);
        let entry = self.entries.iter_mut().filter(is_due).min_by_key(|entry| entry.due)?;
        entry.fire(now, &self.time)
    }
}

impl<E> Entry<E> {
    /// Gives its event, and sets when it fires next.
    fn fire(&mut self, now: Duration, time: &Time) -> Option<Due<E>> {
        let due = self.due.take()?;
        match &mut self.gives {
            Gives::Event(make) => {
                let event = make();
                let mut warning = None;
                if let Some((period, true)) = self.latest {
                    self.due = next_due(due, period, now);
                    warning = self.count_missed(now.saturating_sub(due), period, now, time);
                }
                Some(Due { event, warning })
            }
            Gives::Sequence(left) => {
                let (at, event) = left.pop_front()?;
                self.due = left.front().and_then(|(next, _)| now.checked_add(next.saturating_sub(at)));
                Some(Due { event, warning: None })
            }
        }
    }

    /// Counts the periods missed by firing this `late`, and gives a warning about them now and then.
    fn count_missed(&mut self, late: Duration, period: Duration, now: Duration, time: &Time) -> Option<String> {
        self.missed += late.as_nanos() / period.as_nanos();

        let warned_recently = match self.warned {
            Some(warned) => time.real(now.saturating_sub(warned)) < WARN_EVERY,
            None => false,
        };
        if self.missed == 0 || warned_recently {
            return None;
        }
        let warning = format!("Too late for a {period:?} timer: {} missed", self.missed);
        self.missed = 0;
        self.warned = Some(now);
        Some(warning)
    }
}

/// The next multiple of `period` after `now`, counted from `due`. Lateness doesn't shift
/// the schedule, and periods missed entirely are skipped rather than sent in a burst.
fn next_due(due: Duration, period: Duration, now: Duration) -> Option<Duration> {
    let late = now.saturating_sub(due).as_nanos() % period.as_nanos();
    now.checked_add(period - Duration::from_nanos(late as u64))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::Clock;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn schedule_does_not_drift_and_skips_missed_periods() {
        let t0 = Duration::from_secs(1);
        assert_eq!(next_due(t0, 10 * MS, t0), Some(t0 + 10 * MS));
        assert_eq!(next_due(t0, 10 * MS, t0 + 3 * MS), Some(t0 + 10 * MS));
        assert_eq!(next_due(t0, 10 * MS, t0 + 47 * MS), Some(t0 + 50 * MS));
    }

    #[derive(Debug, PartialEq)]
    enum Fired {
        Fast,
        Slow,
        Once,
        Idle,
        Stopped,
    }

    #[test]
    fn independent_timers_share_one_inbox() {
        let clock = Clock::os();
        let mut timers = Timers::new(Time::Real(clock));
        let fast = timers.add(|| Fired::Fast);
        let slow = timers.add(|| Fired::Slow);
        let once = timers.add(|| Fired::Once);
        let idle = timers.add(|| Fired::Idle);
        let stopped = timers.add(|| Fired::Stopped);

        timers.start(fast, 20 * MS);
        timers.start(slow, 90 * MS);
        timers.start_once(once, 30 * MS);
        timers.start(idle, Duration::ZERO);
        timers.reset(Fired::Idle);
        timers.start_once(idle, Duration::MAX);
        timers.start(stopped, 20 * MS);
        timers.stop(Fired::Stopped);
        // As when its param changes.
        timers.start(stopped, 10 * MS);

        let end = clock.now() + 200 * MS;
        let mut fired = Vec::new();
        while clock.now() < end {
            match timers.take_due() {
                Some(due) => fired.push(due.event),
                None => std::thread::sleep(MS),
            }
        }

        let count = |event| fired.iter().filter(|f| **f == event).count();
        // Upper bounds are loose because a busy machine can oversleep.
        assert!(count(Fired::Fast) >= 5, "{fired:?}");
        assert!(
            count(Fired::Slow) >= 2 && count(Fired::Slow) < count(Fired::Fast),
            "{fired:?}"
        );
        assert_eq!(count(Fired::Once), 1);
        assert_eq!(count(Fired::Idle) + count(Fired::Stopped), 0, "{fired:?}");
    }
}
