//! Tests of the pinger's and ponger's messages.

use std::sync::mpsc;
use std::time::Duration;

use keel_core::prelude::*;
use keel_ping_pong::messages::{PingMsg, PongMsg};
use keel_ping_pong::ponger::{Ponger, PongerCmd};

#[test]
fn pong_matches_the_proto3_wire_format() {
    let msg = PongMsg {
        timestamp_us: Duration::from_micros(2_620_108_968_524),
        count: 43,
        ping_timestamp_us: Duration::from_micros(5),
    };
    let bytes = msg.to_bytes();
    let expected = [0x08, 0xcc, 0xa4, 0xa8, 0xd5, 0xa0, 0x4c, 0x10, 0x2b, 0x18, 0x05];
    assert_eq!(bytes.as_slice(), &expected);
    assert_eq!(PongMsg::decode(&bytes).unwrap(), msg);
}

events! {
    enum ProbeEvent {
        Pong(Msg<PongMsg>) from bus,
    }
}

/// Sends one ping on startup and reports the count in the pong.
struct Probe {
    dst: NodeId,
    count: u32,
    result: mpsc::Sender<(NodeId, u32)>,
}

impl Component for Probe {
    type Event = ProbeEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let ping = PingMsg { timestamp_us: Duration::from_micros(1), count: self.count };
        assert!(send!(ctx, self.dst, ping));
        while let Some(event) = ctx.next().await {
            match event {
                ProbeEvent::Pong(pong) => self.result.send((pong.src, pong.count)).unwrap(),
            }
        }
    }
}

#[test]
fn ponger_replies_only_to_the_node_that_pinged() {
    let mut system = System::new(Clock::os());
    let ponger = system.spawn("ponger", 1, Ponger);
    assert!(system.send(ponger.id, PongerCmd::Start));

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
