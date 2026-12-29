//! The one source of time for timers, log timestamps, and `Context::now_us`.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Where time comes from, passed to `System::new`. Make your own from two functions.
#[derive(Clone, Copy)]
pub struct Clock {
    /// Called from every thread. Must never go backwards.
    pub now_us: fn() -> u64,
    /// Blocks until the next tick, such as a hardware timer interrupt. Timers are checked
    /// on each tick, so the tick rate limits their precision. With `None`, the OS sleeps
    /// until the next timer is due, which needs `now_us` to run at real speed.
    pub wait_tick: Option<fn()>,
}

impl Clock {
    /// The operating system's clock.
    pub fn os() -> Self {
        Self {
            now_us: os_now_us,
            wait_tick: None,
        }
    }

    /// The time since the clock read zero.
    pub fn now(&self) -> Duration {
        Duration::from_micros((self.now_us)())
    }
}

/// Counts from the first call.
fn os_now_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}
