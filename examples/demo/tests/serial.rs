//! The serial link, without a device.

use keel_core::prelude::*;
use keel_demo::serial::{SerialLink, Status};

#[test]
fn a_link_that_cannot_open_says_why_and_ignores_leftovers() {
    let mut link = SerialLink::new();
    let mut check = |path| {
        link.check(path, 115_200, Micros(0), |_| unreachable!("nothing to read"));
        link.status().to_string()
    };
    assert_eq!(check(""), "not connected");
    assert!(check("/dev/no-such-port").starts_with("can't open /dev/no-such-port: "));
    assert!(!link.received(Micros(0)));
    assert!(link.write(b"x").is_err());
    assert!(link.set_baud(9_600, Micros(0)).is_ok());
    link.close();
    assert!(matches!(link.status(), Status::NotConnected));
}
