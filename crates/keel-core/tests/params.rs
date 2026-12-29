//! Setting params from text.

use keel_core::params::ParamTable;
use keel_core::prelude::*;

params! {
    pub struct Sample {
        port: String = String::new() => "Text",
        n: u32 = 5, 1..=9 => "Number",
    }
}

#[test]
fn text_params_take_any_word() {
    let mut params = Sample::default();
    assert_eq!(params.set("port", Some("/dev/ttyUSB0")), Ok(true));
    assert_eq!(params.port, "/dev/ttyUSB0");
    assert!(params.set("port", Some("two words")).is_err());
    assert_eq!(params.port, "/dev/ttyUSB0");
    // How the saver restores an empty one.
    assert_eq!(params.set("port", Some("")), Ok(true));
    assert_eq!(params.port, "");
}

#[test]
fn numbers_still_check_their_range() {
    let mut params = Sample::default();
    assert!(params.set("n", Some("10")).is_err());
    assert_eq!(params.n, 5);
    assert_eq!(params.set("n", Some("9")), Ok(true));
    assert_eq!(params.n, 9);
}
