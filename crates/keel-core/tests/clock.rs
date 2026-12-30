//! How a `Duration` is sent.

use std::time::Duration;

use keel_core::prelude::*;

mod plain {
    keel_core::messages::messages! { 1 Sent { 1 at: u64 } }
}
mod timed {
    keel_core::messages::messages! { 1 Sent { 1 at: std::time::Duration } }
}

#[test]
fn durations_are_sent_and_described_as_u64_microseconds() {
    let bytes = plain::Sent { at: 1_500_000 }.to_bytes();
    let sent = timed::Sent { at: Duration::from_millis(1_500) };
    assert_eq!(sent.to_bytes(), bytes);
    assert_eq!(timed::Sent::decode(&bytes), Ok(sent));
    let described = timed::Sent::SCHEMA.descriptor_set("test");
    assert_eq!(described, plain::Sent::SCHEMA.descriptor_set("test"));
}

#[test]
fn durations_too_long_to_send_do_not_wrap() {
    let bytes = plain::Sent { at: u64::MAX }.to_bytes();
    assert_eq!(timed::Sent { at: Duration::MAX }.to_bytes(), bytes);
}
