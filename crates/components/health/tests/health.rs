//! Instances that hang, recover, and crash.

use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::{Duration, Instant};

use keel_core::prelude::*;
use keel_health::Health;
use keel_ping_pong::pinger::PingerCmd;
use keel_ping_pong::ponger::Ponger;
use keel_testing::Operator;

const PERIOD: Duration = Duration::from_millis(50);

events! {
    enum FaultyEvent {
        Cmd(PingerCmd) to self,
    }
}

/// Hangs on `Start` until told to go on, and panics on `Stop`.
struct Faulty(Receiver<()>);

impl Component for Faulty {
    type Event = FaultyEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        while let Some(event) = ctx.next().await {
            match event {
                FaultyEvent::Cmd(PingerCmd::Start) => self.0.recv().unwrap(),
                FaultyEvent::Cmd(PingerCmd::Stop) => panic!("told to crash"),
                FaultyEvent::Cmd(PingerCmd::Send { .. }) => {}
            }
        }
    }
}

/// Waits for `health` to log exactly `expected`, ignoring the times.
fn wait_for(operator: &Operator, expected: &[&str]) {
    let start = Instant::now();
    loop {
        let lines = operator.show("health");
        let lines = lines.iter().map(|l| l[10..].trim_end());
        // Messages to everyone are shown too.
        let lines: Vec<&str> = lines.filter(|l| !l.starts_with("MSG")).collect();
        if lines == expected {
            return;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "{lines:?}");
        thread::sleep(PERIOD / 10);
    }
}

#[test]
fn health_reports_hangs_recoveries_and_crashes_once_each() {
    let mut system = System::new(Clock::os());
    let operator = Operator::spawn(&mut system);
    // One started before health and one after.
    system.spawn("ponger", 1, Ponger);
    system.spawn("health", 2, Health);
    let (go_on, wait) = mpsc::channel();
    let faulty = system.spawn("faulty", 3, Faulty(wait));
    thread::sleep(PERIOD * 4);
    wait_for(&operator, &[]);

    let hung = "WARN  health       faulty isn't answering";
    let recovered = "HI    health       faulty is answering";
    let crashed = "WARN  health       faulty has stopped";
    system.send(faulty.id, PingerCmd::Start);
    wait_for(&operator, &[hung]);
    go_on.send(()).unwrap();
    wait_for(&operator, &[hung, recovered]);
    system.send(faulty.id, PingerCmd::Stop);
    wait_for(&operator, &[hung, recovered, crashed]);
    thread::sleep(PERIOD * 4);
    wait_for(&operator, &[hung, recovered, crashed]);
    system.shutdown();
}
