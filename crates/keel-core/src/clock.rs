//! The one source of time for timers, log timestamps, and `Context::now_us`.

use std::fmt;
use std::ops::Add;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

crate::field_type! {
    /// A time in microseconds since its clock read zero. A message field of this type is sent
    /// as a `u64`.
    ///
    /// Displayed in seconds with three decimals, unless the format asks for another number.
    #[derive(Copy, Eq, PartialOrd, Ord, Hash)]
    pub struct Micros(u64);
}

impl Micros {
    /// As a plain number, for formats that need one.
    pub fn as_micros(self) -> u64 {
        self.0
    }

    /// In seconds.
    pub fn as_secs(self) -> f64 {
        self.0 as f64 / 1e6
    }

    /// The time from `earlier` to this, or zero if `earlier` is later.
    pub fn since(self, earlier: Self) -> Duration {
        Duration::from_micros(self.0.saturating_sub(earlier.0))
    }
}

impl Add<Duration> for Micros {
    type Output = Self;

    /// Stops at the largest time there is.
    fn add(self, time: Duration) -> Self {
        let micros = u64::try_from(time.as_micros()).unwrap_or(u64::MAX);
        Self(self.0.saturating_add(micros))
    }
}

impl fmt::Display for Micros {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (width, decimals) = (f.width().unwrap_or(0), f.precision().unwrap_or(3));
        write!(f, "{:>width$.decimals$}", self.as_secs())
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::messages::ProtoMessage;

    mod plain {
        crate::messages! { 1 Sent { 1 at: u64 } }
    }
    mod wrapped {
        crate::messages! { 1 Sent { 1 at: crate::clock::Micros } }
    }

    #[test]
    fn micros_are_sent_and_described_as_u64() {
        let bytes = plain::Sent { at: 1_500_000 }.to_bytes();
        let sent = wrapped::Sent { at: Micros(1_500_000) };
        assert_eq!(sent.to_bytes(), bytes);
        assert_eq!(wrapped::Sent::decode(&bytes), Ok(sent));
        let described = wrapped::Sent::SCHEMA.descriptor_set("test");
        assert_eq!(described, plain::Sent::SCHEMA.descriptor_set("test"));
    }

    #[test]
    fn micros_do_not_wrap_and_display_in_seconds() {
        let (early, late) = (Micros(500_000), Micros(1_500_000));
        assert_eq!(late.since(early), Duration::from_secs(1));
        assert_eq!(early.since(late), Duration::ZERO);
        assert_eq!(early + Duration::from_secs(1), late);
        assert_eq!(late + Duration::MAX, Micros(u64::MAX));
        assert_eq!(format!("{late}|{late:>9}|{late:.1}"), "1.500|    1.500|1.5");
    }
}
