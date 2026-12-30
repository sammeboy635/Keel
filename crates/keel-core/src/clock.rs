//! The one source of time for timers, log timestamps, and `Context::now`.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Where time comes from, passed to `System::new`. For a program that runs 1000 times faster than
/// real time: `Clock { speed: 1000, ..Clock::os() }`.
#[derive(Clone, Copy)]
pub struct Clock {
    /// The real time. Called from every thread. Must never go backwards.
    pub now_us: fn() -> u64,
    /// How many times faster than that this clock runs. Timers do too, but components take as long
    /// as ever to handle an event, so at too high a speed they miss periods.
    pub speed: u32,
}

impl Clock {
    /// The operating system's clock.
    pub fn os() -> Self {
        Self { now_us: os_now_us, speed: 1 }
    }

    /// The time since the clock read zero.
    pub fn now(&self) -> Duration {
        Duration::from_micros((self.now_us)().saturating_mul(self.speed.into()))
    }

    /// How long `time` on this clock really takes. Forever if its speed is 0.
    pub(super) fn real(&self, time: Duration) -> Duration {
        time.checked_div(self.speed).unwrap_or(Duration::MAX)
    }
}

/// What a system runs on: a clock, or the time in a simulation, which only the hub changes.
#[derive(Clone)]
pub(super) enum Time {
    Real(Clock),
    Simulated(Arc<Mutex<Duration>>),
}

impl Time {
    pub fn now(&self) -> Duration {
        match self {
            Self::Real(clock) => clock.now(),
            Self::Simulated(now) => *now.lock().unwrap(),
        }
    }

    /// How long `time` really takes, where that means anything.
    pub fn real(&self, time: Duration) -> Duration {
        match self {
            Self::Real(clock) => clock.real(time),
            Self::Simulated(_) => time,
        }
    }

    pub fn is_simulated(&self) -> bool {
        matches!(self, Self::Simulated(_))
    }

    /// Only for a simulation.
    pub fn set(&self, time: Duration) {
        if let Self::Simulated(now) = self {
            *now.lock().unwrap() = time;
        }
    }
}

/// Counts from the first call.
fn os_now_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}
