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

/// Counts from the first call.
fn os_now_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}
