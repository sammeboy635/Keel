//! Tests of the pinger's and ponger's messages.

use std::sync::mpsc;
use std::time::Duration;

use keel_core::prelude::*;
use keel_ping_pong::messages::{PingMsg, PongMsg};
use keel_ping_pong::pinger::PingerEvent;
use keel_ping_pong::ponger::{Ponger, PongerCmd, PongerEvent};

#[test]
fn pong_matches_the_proto3_wire_format() {
    let msg = PongMsg {
        timestamp_us: Micros(2_620_108_968_524),
        count: 43,
    };
    let bytes = msg.to_bytes();
    let expected = [0x08, 0xcc, 0xa4, 0xa8, 0xd5, 0xa0, 0x4c, 0x10, 0x2b];
    assert_eq!(bytes.as_slice(), &expected);
    assert_eq!(PongMsg::decode(&bytes).unwrap(), msg);
}

/// Sends one ping on startup and reports the count in the pong.
struct Probe {
    dst: NodeId,
    count: u32,
    result: mpsc::Sender<(NodeId, u32)>,
}

impl Component for Probe {
    type Event = PingerEvent;
    type Params = ();
    type Tlm = ();

    fn run(self, rx: Inbox<Self>, ctx: Context<Self>) {
        let ping = PingMsg { timestamp_us: Micros(1), count: self.count };
        assert!(ctx.bus.send(self.dst, &ping));
        for event in rx {
            if let PingerEvent::Msg(frame) = event {
                if let Some(pong) = frame.decode::<PongMsg>() {
                    self.result.send((frame.src, pong.count)).unwrap();
                }
            }
        }
    }
}

#[test]
fn ponger_replies_only_to_the_node_that_pinged() {
    let mut system = System::new(Clock::os());
    let ponger = system.spawn("ponger", 1, Ponger);
    assert!(ponger.send(PongerEvent::Cmd(PongerCmd::Start)));

    let mut probe = |name, id, dst, count| {
        let (result, rx) = mpsc::channel();
        system.spawn(name, id, Probe { dst, count, result });
        rx
    };
    let nav = probe("nav", 2, 1, 10);
    let aux = probe("aux", 3, ALL_NODES, 20);
    let wait = Duration::from_secs(1);
    assert_eq!(nav.recv_timeout(wait), Ok((1, 11)));
    assert_eq!(aux.recv_timeout(wait), Ok((1, 21)));
    system.shutdown();
    assert!(nav.try_recv().is_err());
    assert!(aux.try_recv().is_err());
}
