//! Who hears a message on the bus, and frames for links.

use std::sync::mpsc;

use keel_core::bus::{Bus, Frame};
use keel_core::log::Log;
use keel_core::prelude::*;

messages! {
    9 Note { 1 n: u32 }
}

#[test]
fn frame_roundtrip_and_validation() {
    let frame = Frame {
        dst: 1,
        src: u32::MAX,
        kind: 9,
        payload: vec![7; 300],
    };
    assert_eq!(Frame::from_bytes(&frame.to_bytes()), Ok(frame.clone()));
    assert!(Frame::from_bytes(
        &Frame {
            src: 0,
            ..frame.clone()
        }
        .to_bytes()
    )
    .is_err());
    assert!(Frame::from_bytes(&Frame { kind: 0, ..frame }.to_bytes()).is_err());
    // dst = 2^32 must not wrap around to a broadcast.
    assert!(
        Frame::from_bytes(&[0x08, 0x80, 0x80, 0x80, 0x80, 0x10, 0x10, 1, 0x18, 9]).is_err()
    );
}

#[test]
fn addressing_rules() {
    let log = Log::spawn(Clock::os());
    let (tx, recorded) = mpsc::channel();
    log.listen(move |item| tx.send(item.clone()).is_ok());
    let bus = Bus::spawn(log.emitter("bus", ALL_NODES));
    let inboxes = [ALL_NODES, 1, 2, 3].map(|id| {
        let (tx, rx) = mpsc::channel();
        bus.attach(id, move |message| tx.send(message.clone()).is_ok());
        rx
    });

    let port = |id| bus.port(log.emitter("test", id));
    assert!(port(2).send(1, &Note { n: 10 }));
    assert!(port(2).send(ALL_NODES, &Note { n: 20 }));
    assert!(port(2).send(77, &Note { n: 30 }));
    assert!(!port(ALL_NODES).send(1, &Note { n: 40 }));
    bus.stop();

    let heard = inboxes.map(|rx| {
        rx.try_iter()
            .map(|m| m.decode::<Note>().unwrap().n)
            .collect::<Vec<_>>()
    });
    assert_eq!(heard[0], [10, 20, 30], "0 hears everything");
    assert_eq!(heard[1], [10, 20], "a node hears its own ID and broadcasts");
    assert!(
        heard[2].is_empty(),
        "the sender doesn't hear its own broadcast"
    );
    assert_eq!(heard[3], [20]);

    log.stop();
    let warnings = recorded.iter().filter(|item| item.source == "bus");
    let warnings: Vec<_> = warnings.map(|w| LogPacket::decode(&w.payload).unwrap()).collect();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].message, "No node 77 (kind 9 from node 2)");
}
