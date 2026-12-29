//! Messages as bytes.

use keel_core::prelude::*;

messages! {
    1 Sample { 1 on: bool, 2 n: u32, 3 big: u64, 15 x: f64, 16 text: String }
    2 Partial { 2 n: u32 }
}

#[test]
fn every_field_type_roundtrips() {
    let widest = Sample {
        on: true,
        n: u32::MAX,
        big: u64::MAX,
        x: -1.5,
        text: "é".into(),
    };
    let wire = widest.to_bytes();
    assert_eq!(Sample::decode(&wire), Ok(widest));
    assert!(Sample::default().to_bytes().is_empty());
    // Unknown fields are skipped, and a cut-off message is an error.
    assert_eq!(Partial::decode(&wire), Ok(Partial { n: u32::MAX }));
    assert!(Sample::decode(&wire[..wire.len() - 1]).is_err());
    // So is a value that doesn't fit its field: a wrong type, or 2^64.
    assert!(Partial::decode(&[0x12, 0]).is_err());
    assert!(Sample::decode(&[0x18, 255, 255, 255, 255, 255, 255, 255, 255, 255, 2]).is_err());
}
