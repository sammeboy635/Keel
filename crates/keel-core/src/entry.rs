//! Log lines: `log!`, and the proto3 message that each one is.
//!
//! A line goes on the bus like anything else, but isn't addressed to anyone. keel keeps and prints none
//! itself: that's up to the components that list `Line(LogPacket) from all`, or any `Msg`, as the console
//! and the recorder do.

use std::fmt;
use std::time::Duration;

/// Lowest to highest. `LO` and `HI` are normal activity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Details for finding a fault.
    DIAG = 1,
    /// Frequent normal activity.
    #[default]
    LO,
    /// Normal activity worth noticing.
    HI,
    /// Something is wrong, but it keeps running.
    WARN,
    /// It can't go on.
    FATAL,
}

impl Severity {
    const ALL: [Self; 5] = [Self::DIAG, Self::LO, Self::HI, Self::WARN, Self::FATAL];
    /// By number; proto3 enums must have a 0.
    pub const NAMES: &'static [&'static str] =
        &["UNSPECIFIED", "DIAG", "LO", "HI", "WARN", "FATAL"];

    /// Its name in capitals, such as `WARN`.
    pub fn name(self) -> &'static str {
        Self::NAMES[self as usize]
    }

    /// The severity with this number on the wire.
    pub fn from_number(number: u64) -> Option<Self> {
        Self::ALL.into_iter().find(|s| *s as u64 == number)
    }

    /// Reads a name, in capitals or not.
    pub fn parse(raw: &str) -> Option<Self> {
        let mut all = Self::ALL.into_iter();
        all.find(|s| raw.eq_ignore_ascii_case(s.name()))
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.name())
    }
}

crate::messages! {
    /// One line of the log. `module` is the name of the component instance that logged it.
    ///
    /// Don't reuse field number 6: it was the event ID.
    0 LogPacket {
        1 timestamp_us: Duration,
        2 module: String,
        3 name: String,
        4 severity: Severity,
        5 message: String,
    }
}

/// Logs one line, with the severity's name and text as for `format!`:
/// `log!(ctx, WARN, "Can't send: {error}")`.
///
/// `ctx` is anything with a `bus` field that's a `Bus`, such as a `Context` or a `Host`. If the severity
/// is only known at run time, use `ctx.bus.log`.
#[macro_export]
macro_rules! log {
    ($ctx:expr, $severity:ident, $($text:tt)+) => {
        $ctx.bus.log($crate::entry::Severity::$severity, ::std::format!($($text)+))
    };
}

pub use log;
