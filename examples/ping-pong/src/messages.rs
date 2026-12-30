//! What the pinger and the ponger send each other.

use std::time::Duration;

use keel_core::prelude::*;

messages! {
    1 PingMsg { 1 timestamp_us: Duration, 2 count: u32 }
    2 PongMsg { 1 timestamp_us: Duration, 2 count: u32 }
}
