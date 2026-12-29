//! What the pinger and the ponger send each other.

use keel_core::prelude::*;

messages! {
    1 PingMsg { 1 timestamp_us: Micros, 2 count: u32 }
    2 PongMsg { 1 timestamp_us: Micros, 2 count: u32 }
}
