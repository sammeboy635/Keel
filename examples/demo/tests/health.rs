//! Features that reach other instances through `Instance(Handle)`.

mod common;

use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use common::Operator;
use keel_core::prelude::*;
use keel_demo::health::Health;
use keel_ping_pong::pinger::{Pinger, PingerCmd, PingerEvent, PingerParams};
use keel_ping_pong::ponger::Ponger;

const PERIOD: Duration = Duration::from_millis(50);

/// Hangs on `Start` until told to go on, and panics on `Stop`.
struct Faulty(Receiver<()>);

impl Component for Faulty {
    type Event = PingerEvent;
    type Params = PingerParams;
    type Tlm = ();

    fn run(self, rx: Inbox<Self>, _ctx: Context<Self>) {
        for event in rx {
            match event {
                PingerEvent::Cmd(PingerCmd::Start) => self.0.recv().unwrap(),
                PingerEvent::Cmd(PingerCmd::Stop) => panic!("told to crash"),
                _ => {}
            }
        }
    }
}

/// Waits for `health` to log exactly `expected`, ignoring the times.
fn wait_for(operator: &Operator, expected: &[&str]) {
    let start = Instant::now();
    loop {
        let lines = operator.show("health");
        let lines: Vec<&str> = lines.iter().map(|l| l[10..].trim_end()).collect();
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
    system.spawn("health", 2, Health { period: PERIOD });
    let (go_on, wait) = mpsc::channel();
    let faulty = system.spawn("faulty", 3, Faulty(wait));
    thread::sleep(PERIOD * 4);
    wait_for(&operator, &[]);

    let hung = "WARN  health       faulty isn't answering";
    let recovered = "HI    health       faulty is answering";
    let crashed = "WARN  health       faulty has stopped";
    faulty.send(PingerEvent::Cmd(PingerCmd::Start));
    wait_for(&operator, &[hung]);
    go_on.send(()).unwrap();
    wait_for(&operator, &[hung, recovered]);
    faulty.send(PingerEvent::Cmd(PingerCmd::Stop));
    wait_for(&operator, &[hung, recovered, crashed]);
    thread::sleep(PERIOD * 4);
    wait_for(&operator, &[hung, recovered, crashed]);
    system.shutdown();
}

events! {
    enum TunerEvent {
        Instance(Handle),
    }
}

/// Sets two params on every pinger in one call.
struct Tuner;

impl Component for Tuner {
    type Event = TunerEvent;
    type Params = ();
    type Tlm = ();

    fn run(self, rx: Inbox<Self>, _ctx: Context<Self>) {
        for event in rx {
            let TunerEvent::Instance(instance) = event;
            instance.call(|host| {
                let _ = host.set_param("interval_ms", Some("5"));
                let _ = host.set_param("max_pings", Some("7"));
            });
        }
    }
}

events! {
    enum TunedEvent {
        IntervalChanged on PingerParams.interval_ms,
        MaxPingsChanged on PingerParams.max_pings,
    }
}

/// Reports each param it's told about.
struct Tuned(Sender<&'static str>);

impl Component for Tuned {
    type Event = TunedEvent;
    type Params = PingerParams;
    type Tlm = ();

    fn run(self, rx: Inbox<Self>, _ctx: Context<Self>) {
        for event in rx {
            let name = match event {
                TunedEvent::IntervalChanged => "interval_ms",
                TunedEvent::MaxPingsChanged => "max_pings",
            };
            self.0.send(name).unwrap();
        }
    }
}

#[test]
fn a_component_can_set_params_on_the_others() {
    let mut system = System::new(Clock::os());
    let operator = Operator::spawn(&mut system);
    system.spawn("ponger", 1, Ponger);
    system.spawn("tuner", 2, Tuner);
    let (tx, rx) = mpsc::channel();
    system.spawn("tuned", 3, Tuned(tx));
    system.spawn("pinger", 4, Pinger { ponger: 1 });

    let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!([next(), next()], ["interval_ms", "max_pings"]);
    assert_eq!(operator.param("tuned.max_pings"), "7");
    assert_eq!(operator.param("ponger.step"), "1");
    system.shutdown();
}
