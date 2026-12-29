//! Timers that arrive as ordinary events, so components never sleep or poll.
//!
//! One thread serves every timer. It sleeps until the next one is due, or, if the clock has
//! its own ticks, checks them on each tick. Then a timer can fire up to one tick late, and
//! at most once per tick.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use super::clock::Clock;

/// Owning instance, then a number unique within it.
type TimerId = (&'static str, u32);

/// Sends the timer's event; `false` if the component has stopped.
type Fire = Box<dyn Fn() -> bool + Send>;

/// When a timer fires next, and its period if it repeats.
type Schedule = Option<(Duration, Option<Duration>)>;

enum TimerMsg {
    Create(TimerId, Fire),
    Set(TimerId, Schedule),
    Remove(TimerId),
}

/// One timer, created with `Context::timer`. Starts idle and is removed when dropped.
///
/// `every` and `after` replace whatever was set before. An event sent just before `stop`
/// can still be in the inbox, so check your own state when handling it.
pub struct Timer {
    id: TimerId,
    service: TimerService,
}

impl Timer {
    /// Fires repeatedly, first after one `period`. A zero period stops the timer.
    pub fn every(&self, period: Duration) {
        if period.is_zero() {
            return self.stop();
        }
        self.start(period, Some(period));
    }

    /// Fires once.
    pub fn after(&self, delay: Duration) {
        self.start(delay, None);
    }

    /// Makes it idle again. It can be started again later.
    pub fn stop(&self) {
        self.service.send(TimerMsg::Set(self.id, None));
    }

    fn start(&self, delay: Duration, period: Option<Duration>) {
        let due = self.service.clock.now().checked_add(delay);
        let schedule = due.map(|due| (due, period));
        self.service.send(TimerMsg::Set(self.id, schedule));
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        self.service.send(TimerMsg::Remove(self.id));
    }
}

/// Handle for the timer thread.
#[derive(Clone)]
pub struct TimerService {
    clock: Clock,
    tx: Sender<TimerMsg>,
}

impl TimerService {
    /// The thread ends by itself once every handle and timer is dropped.
    pub fn spawn(clock: Clock) -> Self {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || run(clock, rx));
        Self { clock, tx }
    }

    /// Makes an idle timer that calls `fire` on the timer thread. `fire` returns `false` if
    /// nobody listens any more, which removes the timer.
    pub fn create(&self, id: TimerId, fire: impl Fn() -> bool + Send + 'static) -> Timer {
        self.send(TimerMsg::Create(id, Box::new(fire)));
        let service = self.clone();
        Timer { id, service }
    }

    fn send(&self, msg: TimerMsg) {
        let _ = self.tx.send(msg);
    }
}

struct Entry {
    id: TimerId,
    fire: Fire,
    schedule: Schedule,
}

impl Entry {
    /// Fires if due; `false` if the component has stopped.
    fn poll(&mut self, now: Duration) -> bool {
        let Some((due, period)) = self.schedule.filter(|(due, _)| *due <= now) else {
            return true;
        };
        self.schedule = period.and_then(|p| Some((next_due(due, p, now)?, period)));
        (self.fire)()
    }
}

/// The next multiple of `period` after `now`, counted from `due`. Lateness doesn't shift
/// the schedule, and periods missed entirely are skipped rather than sent in a burst.
fn next_due(due: Duration, period: Duration, now: Duration) -> Option<Duration> {
    let late = now.saturating_sub(due).as_nanos() % period.as_nanos();
    now.checked_add(period - Duration::from_nanos(late as u64))
}

fn run(clock: Clock, rx: Receiver<TimerMsg>) {
    let mut timers: Vec<Entry> = Vec::new();
    loop {
        let mut wait = if let Some(wait_tick) = clock.wait_tick {
            wait_tick();
            Duration::ZERO
        } else {
            let next = timers.iter().filter_map(|t| t.schedule).min();
            next.map_or(Duration::MAX, |(due, _)| due.saturating_sub(clock.now()))
        };
        // Handle every message that's waiting. One that arrives ends the sleep early.
        loop {
            match rx.recv_timeout(wait) {
                Ok(TimerMsg::Create(id, fire)) => timers.push(Entry {
                    id,
                    fire,
                    schedule: None,
                }),
                Ok(TimerMsg::Set(id, schedule)) => {
                    if let Some(timer) = timers.iter_mut().find(|t| t.id == id) {
                        timer.schedule = schedule;
                    }
                }
                Ok(TimerMsg::Remove(id)) => timers.retain(|t| t.id != id),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return,
            }
            wait = Duration::ZERO;
        }
        let now = clock.now();
        timers.retain_mut(|t| t.poll(now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let service = TimerService::spawn(Clock::os());
        let (tx, rx) = mpsc::channel();
        let timer = |n, name: &'static str| {
            let tx = tx.clone();
            service.create(("test", n), move || tx.send(name).is_ok())
        };
        let (fast, slow, once) = (timer(0, "fast"), timer(1, "slow"), timer(2, "once"));
        let (idle, stopped, dropped) = (timer(3, "idle"), timer(4, "stopped"), timer(5, "dropped"));

        fast.every(20 * MS);
        slow.every(90 * MS);
        once.after(30 * MS);
        idle.every(Duration::ZERO);
        idle.after(Duration::MAX);
        stopped.every(20 * MS);
        stopped.stop();
        dropped.every(20 * MS);
        drop(dropped);
        thread::sleep(200 * MS);

        let fired: Vec<_> = rx.try_iter().collect();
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
