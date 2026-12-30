//! Timers that arrive as ordinary events, so components never sleep or poll.
//!
//! Each component's `Context` keeps its own, and tells the hub when the next one is due.

use std::collections::VecDeque;
use std::time::Duration;

use super::entry::Severity;
use super::log::Emitter;
use super::sequence::{Sequence, Timetable};

/// The least time between two warnings about the same timer, so that they don't flood the log.
const WARN_EVERY: Duration = Duration::from_secs(10);

/// One of a component's timers, created with `Context::timer`. Use it with that `Context`: `start`,
/// `start_once`, `reset`, and `stop`.
#[derive(Debug)]
pub struct Timer(usize);

/// Every timer and sequence of one instance.
pub(super) struct Timers<E> {
    entries: Vec<Entry<E>>,
    log: Emitter,
}

struct Entry<E> {
    gives: Gives<E>,
    /// When it fires next; `None` while idle.
    due: Option<Duration>,
    /// The latest time it was started with, and whether it repeats.
    latest: Option<(Duration, bool)>,
    /// Periods missed since the last warning, and when that was.
    missed: u128,
    warned: Option<Duration>,
}

/// What the component gets when an entry is due.
enum Gives<E> {
    /// What this makes.
    Event(Box<dyn Fn() -> E + Send>),
    /// The first of these, which are the rest of a timetable.
    Sequence(VecDeque<(Duration, E)>),
}

impl<E> Timers<E> {
    pub fn new(log: Emitter) -> Self {
        Self { entries: Vec::new(), log }
    }

    pub fn add(&mut self, event: impl Fn() -> E + Send + 'static) -> Timer {
        self.add_entry(Gives::Event(Box::new(event)))
    }

    pub fn add_sequence(&mut self) -> Sequence {
        Sequence(self.add_entry(Gives::Sequence(VecDeque::new())))
    }

    fn add_entry(&mut self, gives: Gives<E>) -> Timer {
        self.entries.push(Entry { gives, due: None, latest: None, missed: 0, warned: None });
        Timer(self.entries.len() - 1)
    }

    pub fn start(&mut self, timer: &Timer, period: Duration) {
        self.set(timer, period, true);
    }

    pub fn start_once(&mut self, timer: &Timer, delay: Duration) {
        self.set(timer, delay, false);
    }

    pub fn reset(&mut self, timer: &Timer) {
        if let Some((time, repeats)) = self.entries[timer.0].latest {
            self.set(timer, time, repeats);
        }
    }

    pub fn stop(&mut self, timer: &Timer) {
        self.entries[timer.0].due = None;
    }

    fn set(&mut self, timer: &Timer, time: Duration, repeats: bool) {
        let now = self.log.time.now();
        let stops = repeats && time.is_zero();
        let entry = &mut self.entries[timer.0];
        entry.latest = Some((time, repeats));
        entry.due = if stops { None } else { now.checked_add(time) };
    }

    pub fn play(&mut self, sequence: &Sequence, timetable: Timetable<E>) {
        let now = self.log.time.now();
        let entry = &mut self.entries[sequence.0 .0];
        entry.due = timetable.0.front().and_then(|(at, _)| now.checked_add(*at));
        entry.gives = Gives::Sequence(timetable.0);
    }

    pub fn cancel(&mut self, sequence: &Sequence) {
        let entry = &mut self.entries[sequence.0 .0];
        entry.due = None;
        entry.gives = Gives::Sequence(VecDeque::new());
    }

    pub fn is_playing(&self, sequence: &Sequence) -> bool {
        match &self.entries[sequence.0 .0].gives {
            Gives::Sequence(left) => !left.is_empty(),
            Gives::Event(_) => false,
        }
    }

    /// When the next one is due.
    pub fn next_due(&self) -> Option<Duration> {
        self.entries.iter().filter_map(|entry| entry.due).min()
    }

    /// The event of the one that has been due the longest, if any is.
    pub fn take_due(&mut self) -> Option<E> {
        let now = self.log.time.now();
        let is_due = |entry: &&mut Entry<E>| entry.due.is_some_and(|due| due <= now);
        let entry = self.entries.iter_mut().filter(is_due).min_by_key(|entry| entry.due)?;
        entry.fire(now, &self.log)
    }
}

impl<E> Entry<E> {
    /// Gives its event, and sets when it fires next.
    fn fire(&mut self, now: Duration, log: &Emitter) -> Option<E> {
        let due = self.due.take()?;
        match &mut self.gives {
            Gives::Event(make) => {
                let event = make();
                if let Some((period, true)) = self.latest {
                    self.due = next_due(due, period, now);
                    self.count_missed(now.saturating_sub(due), period, now, log);
                }
                Some(event)
            }
            Gives::Sequence(left) => {
                let (at, event) = left.pop_front()?;
                self.due = left.front().and_then(|(next, _)| now.checked_add(next.saturating_sub(at)));
                Some(event)
            }
        }
    }

    /// Counts the periods missed by firing this `late`, and warns about them.
    fn count_missed(&mut self, late: Duration, period: Duration, now: Duration, log: &Emitter) {
        self.missed += late.as_nanos() / period.as_nanos();

        let warned_recently = match self.warned {
            Some(warned) => log.time.real(now.saturating_sub(warned)) < WARN_EVERY,
            None => false,
        };
        if self.missed == 0 || warned_recently {
            return;
        }
        log.write(Severity::WARN, format!("Too late for a {period:?} timer: {} missed", self.missed));
        self.missed = 0;
        self.warned = Some(now);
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
    use crate::hub::Hub;

    const MS: Duration = Duration::from_millis(1);

    #[test]
    fn schedule_does_not_drift_and_skips_missed_periods() {
        let t0 = Duration::from_secs(1);
        assert_eq!(next_due(t0, 10 * MS, t0), Some(t0 + 10 * MS));
        assert_eq!(next_due(t0, 10 * MS, t0 + 3 * MS), Some(t0 + 10 * MS));
        assert_eq!(next_due(t0, 10 * MS, t0 + 47 * MS), Some(t0 + 50 * MS));
    }

    #[test]
    fn independent_timers_share_one_inbox() {
        let clock = Clock::os();
        let hub = Hub::new(clock);
        let mut timers = Timers::new(hub.emitter("test", 1));
        let [fast, slow, once, idle, stopped] =
            ["fast", "slow", "once", "idle", "stopped"].map(|name| timers.add(move || name));

        timers.start(&fast, 20 * MS);
        timers.start(&slow, 90 * MS);
        timers.start_once(&once, 30 * MS);
        timers.start(&idle, Duration::ZERO);
        timers.reset(&idle);
        timers.start_once(&idle, Duration::MAX);
        timers.start(&stopped, 20 * MS);
        timers.stop(&stopped);

        let end = clock.now() + 200 * MS;
        let mut fired = Vec::new();
        while clock.now() < end {
            match timers.take_due() {
                Some(name) => fired.push(name),
                None => std::thread::sleep(MS),
            }
        }

        let count = |name| fired.iter().filter(|f| **f == name).count();
        // Upper bounds are loose because a busy machine can oversleep.
        assert!(count("fast") >= 5, "{fired:?}");
        assert!(
            count("slow") >= 2 && count("slow") < count("fast"),
            "{fired:?}"
        );
        assert_eq!(count("once"), 1);
        assert_eq!(count("idle") + count("stopped"), 0, "{fired:?}");
    }
}
