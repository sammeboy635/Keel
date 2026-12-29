//! `Micros`: its arithmetic, and how it's sent.

use std::time::Duration;

use keel_core::prelude::*;

mod plain {
    keel_core::messages::messages! { 1 Sent { 1 at: u64 } }
}
mod wrapped {
    keel_core::messages::messages! { 1 Sent { 1 at: keel_core::clock::Micros } }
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
