//! The serial link, without a device.

use std::time::Duration;

use keel_demo::serial::{SerialLink, Status};

#[test]
fn a_link_that_cannot_open_says_why_and_ignores_leftovers() {
    let mut link = SerialLink::new();
    let mut check = |path| {
        link.check(path, 115_200, Duration::ZERO, |_| unreachable!("nothing to read"));
        link.status().to_string()
    };
    assert_eq!(check(""), "not connected");
    assert!(check("/dev/no-such-port").starts_with("can't open /dev/no-such-port: "));
    assert!(!link.received(Duration::ZERO));
    assert!(link.write(b"x").is_err());
    assert!(link.set_baud(9_600, Duration::ZERO).is_ok());
    link.close();
    assert!(matches!(link.status(), Status::NotConnected));
}
