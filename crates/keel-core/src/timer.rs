//! Timers that arrive as ordinary events, so components never sleep or poll.
//!
//! Each component keeps its own, and its inbox sleeps until the next one is due.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use super::clock::Clock;
use super::entry::Severity;
use super::log::Emitter;

/// The least time between two warnings about the same timer, so that they don't flood the log.
const WARN_EVERY: Duration = Duration::from_secs(10);

/// One timer, created with `Context::timer`. Starts idle and is removed when dropped.
///
/// Starting it replaces whatever was set before. Once it's stopped, started again, reset, or
/// dropped, nothing arrives from before that.
#[must_use = "dropping a timer cancels it"]
pub struct Timer(Rc<State>);

struct State {
    clock: Clock,
    /// When it fires next; `None` while idle.
    due: Cell<Option<Duration>>,
    /// The latest time it was started with, and whether it repeats.
    latest: Cell<Option<(Duration, bool)>>,
    /// Periods missed since the last warning, and when that was.
    missed: Cell<u128>,
    warned: Cell<Option<Duration>>,
}

impl State {
    /// Sets when it fires next, now that it has fired.
    fn fired(&self, now: Duration, log: &Emitter) {
        let (Some(due), Some((time, repeats))) = (self.due.get(), self.latest.get()) else {
            return;
        };
        if repeats {
            self.count_missed(due, time, now, log);
            self.due.set(next_due(due, time, now));
        } else {
            self.due.set(None);
        }
    }

    /// Counts the periods missed by firing at `now` instead of `due`, and warns about them.
    fn count_missed(&self, due: Duration, period: Duration, now: Duration, log: &Emitter) {
        let late = now.saturating_sub(due);
        let missed = self.missed.get() + late.as_nanos() / period.as_nanos();
        self.missed.set(missed);

        let warned_recently = match self.warned.get() {
            Some(warned) => self.clock.real(now.saturating_sub(warned)) < WARN_EVERY,
            None => false,
        };
        if missed == 0 || warned_recently {
            return;
        }
        log.write(Severity::WARN, format!("Too late for a {period:?} timer: {missed} missed"));
        self.missed.set(0);
        self.warned.set(Some(now));
    }
}

impl Timer {
    /// Fires repeatedly, first after one `period`. A zero period stops the timer.
    pub fn start(&self, period: Duration) {
        self.set(period, true);
    }

    /// Fires once, after `delay`. Zero fires right away.
    pub fn start_once(&self, delay: Duration) {
        self.set(delay, false);
    }

    /// Makes it idle. It can be started again later.
    pub fn stop(&self) {
        self.0.due.set(None);
    }

    /// Starts counting again from zero, with the time it was last started with. Also restarts
    /// a timer that was stopped or has fired; does nothing if it was never started.
    pub fn reset(&self) {
        if let Some((time, repeats)) = self.0.latest.get() {
            self.set(time, repeats);
        }
    }

    fn set(&self, time: Duration, repeats: bool) {
        self.0.latest.set(Some((time, repeats)));
        if repeats && time.is_zero() {
            return self.stop();
        }
        self.0.due.set(self.0.clock.now().checked_add(time));
    }
}

/// What the component's list knows about one timer.
struct Entry<E> {
    /// Weak, so that the timer is gone once the component drops its `Timer`.
    timer: Weak<State>,
    /// Makes the event when the timer fires, which it's given.
    make: Box<dyn Fn(&Timer) -> Option<E>>,
}

impl<E> Entry<E> {
    /// When it fires next; `None` if it's idle or was dropped.
    fn due(&self) -> Option<Duration> {
        self.timer.upgrade()?.due.get()
    }
}

/// Every timer of one instance. Shared by its inbox and context, which stay on one thread.
pub(super) struct Timers<E> {
    log: Emitter,
    entries: RefCell<Vec<Entry<E>>>,
}

impl<E> Timers<E> {
    pub(super) fn new(log: Emitter) -> Self {
        Self { log, entries: RefCell::default() }
    }

    /// Makes an idle timer.
    pub(super) fn add(&self, make: impl Fn(&Timer) -> Option<E> + 'static) -> Timer {
        let state = Rc::new(State {
            clock: self.log.clock,
            due: Cell::default(),
            latest: Cell::default(),
            missed: Cell::default(),
            warned: Cell::default(),
        });
        let mut entries = self.entries.borrow_mut();
        entries.retain(|entry| entry.timer.strong_count() > 0);
        entries.push(Entry { timer: Rc::downgrade(&state), make: Box::new(make) });
        Timer(state)
    }

    /// The event of the timer that has been due the longest, if any is.
    pub(super) fn take_due(&self) -> Option<E> {
        let now = self.log.clock.now();
        let entries = self.entries.borrow();
        let is_due = |entry: &&Entry<E>| entry.due().is_some_and(|due| due <= now);
        let entry = entries.iter().filter(is_due).min_by_key(|entry| entry.due())?;

        let timer = Timer(entry.timer.upgrade()?);
        timer.0.fired(now, &self.log);
        (entry.make)(&timer)
    }

    /// How long to sleep until the next one is due.
    pub(super) fn wait(&self) -> Duration {
        let entries = self.entries.borrow();
        let clock = self.log.clock;
        match entries.iter().filter_map(Entry::due).min() {
            Some(due) => clock.real(due.saturating_sub(clock.now())),
            None => Duration::MAX,
        }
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
    use crate::log::Log;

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
        let timers = Timers::new(Log::spawn(clock).emitter("test", 1));
        let timer = |name: &'static str| timers.add(move |_| Some(name));
        let (fast, slow, once) = (timer("fast"), timer("slow"), timer("once"));
        let (idle, stopped, dropped) = (timer("idle"), timer("stopped"), timer("dropped"));

        fast.start(20 * MS);
        slow.start(90 * MS);
        once.start_once(30 * MS);
        idle.start(Duration::ZERO);
        idle.reset();
        idle.start_once(Duration::MAX);
        stopped.start(20 * MS);
        stopped.stop();
        dropped.start(20 * MS);
        drop(dropped);

        let end = clock.now() + 200 * MS;
        let mut fired = Vec::new();
        while clock.now() < end {
            match timers.take_due() {
                Some(name) => fired.push(name),
                None => std::thread::sleep(timers.wait().min(10 * MS)),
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
        assert_eq!(
            count("idle") + count("stopped") + count("dropped"),
            0,
            "{fired:?}"
        );
    }
}
