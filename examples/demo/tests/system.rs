//! Tests of the components working together. Unit tests of private code live next to it.

mod common;

use common::Operator;
use keel_core::prelude::*;
use keel_ping_pong::pinger::Pinger;
use keel_ping_pong::ponger::Ponger;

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
