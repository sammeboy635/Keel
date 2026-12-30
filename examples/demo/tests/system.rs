//! Tests of the components working together. Unit tests of private code live next to it.

use std::sync::mpsc::{self, Sender};
use std::time::Duration;

use keel_core::prelude::*;
use keel_ping_pong::pinger::{Pinger, PingerParams};
use keel_ping_pong::ponger::Ponger;
use keel_testing::Operator;

#[test]
fn instances_of_one_component_have_separate_params() {
    let mut system = System::new(Clock::os());
    let operator = Operator::spawn(&mut system);
    system.spawn("ponger", 1, Ponger);
    system.spawn("nav_pinger", 2, Pinger { ponger: 1 });
    system.spawn("aux_pinger", 3, Pinger { ponger: 1 });

    let set = operator.run("param set aux_pinger.interval_ms 50");
    assert_eq!(set, "aux_pinger.interval_ms = 50");
    assert_eq!(operator.param("aux_pinger.interval_ms"), "50");
    assert_eq!(operator.param("nav_pinger.interval_ms"), "1000");

    operator.refused("param set ponger.step 999");
    operator.refused("param set interval_ms 50");
    operator.refused("param set ponger.interval_ms 50");
    operator.refused("param get nobody.step");
    operator.run("param reset aux_pinger.interval_ms");
    assert_eq!(operator.param("aux_pinger.interval_ms"), "1000");
    system.shutdown();
}

#[test]
fn the_console_controls_itself_and_stops_the_program() {
    let mut system = System::new(Clock::os());
    let operator = Operator::spawn(&mut system);
    operator.run("param set console.level warn");
    assert_eq!(operator.param("console.level"), "WARN");
    let refused = operator.refused("param set console.level loud");
    assert_eq!(refused, "Invalid Severity value: loud");
    operator.run("console mute bus");
    operator.refused("nope start");
    operator.refused("param nope");
    assert!(operator.run("help").contains("console mute <instance: String>"));
    operator.run("quit");
    system.wait();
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

    async fn run(self, mut rx: Inbox<Self>, _ctx: Context<Self>) {
        while let Some(event) = rx.next().await {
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

    async fn run(self, mut rx: Inbox<Self>, _ctx: Context<Self>) {
        while let Some(event) = rx.next().await {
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
