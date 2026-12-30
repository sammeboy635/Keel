//! A navigator that listens to one of two GNSS receivers, for five seconds:
//! `cargo run -p keel-follow`.
//!
//! Both receivers send to everyone all the time. The navigator only wakes for the one that its
//! param `gnss` names, and the operator switches that halfway. Each monitor only wakes for the one
//! it was given when it was spawned.

mod monitor;
mod navigator;
mod receiver;

use std::thread;
use std::time::Duration;

use keel_core::prelude::*;
use monitor::Monitor;
use navigator::Navigator;
use receiver::Receiver;

events! {
    enum OperatorEvent {
        Instance(Handle),
        SlowDown after 1200 ms,
        Switch after 2700 ms,
    }
}

/// Sets params, as a person would with a console.
struct Operator;

impl Component for Operator {
    type Event = OperatorEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let mut handles = Vec::new();
        while let Some(event) = ctx.next().await {
            match event {
                OperatorEvent::Instance(handle) => handles.push(handle),
                OperatorEvent::SlowDown => {
                    // The navigator hears about the first of these, but not the second.
                    set(&handles, "gnss_a", "period_ms", 1000);
                    set(&handles, "gnss_b", "period_ms", 1000);
                }
                OperatorEvent::Switch => set(&handles, "navigator", "gnss", GNSS_B),
            }
        }
    }
}

fn set(handles: &[Handle], instance: &str, param: &'static str, value: u32) {
    for handle in handles.iter().filter(|handle| handle.name == instance) {
        handle.call(move |host| {
            if let Err(error) = host.set_param(param, Some(&value.to_string())) {
                log!(host, WARN, "Can't set {param}: {error}");
            }
        });
    }
}

events! {
    enum PrinterEvent {
        Line(Msg<LogPacket>) from log,
    }
}

/// Prints the log, because keel itself prints nothing.
struct Printer;

impl Component for Printer {
    type Event = PrinterEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        while let Some(event) = ctx.next().await {
            match event {
                PrinterEvent::Line(line) => {
                    let LogPacket { timestamp_us, severity, module, message, .. } = line.contents;
                    let time = timestamp_us.as_secs_f64();
                    println!("{time:.3} {severity} {module}: {message}");
                }
            }
        }
    }
}

nodes! {
    PRINTER,
    GNSS_A,
    GNSS_B,
    NAVIGATOR,
    OPERATOR,
    MONITOR_A,
    MONITOR_B,
}

fn main() {
    let mut system = System::new(Clock::os());
    // First, so it doesn't miss anything.
    system.spawn("printer", PRINTER, Printer);
    system.spawn("gnss_a", GNSS_A, Receiver { latitude_deg: 59.91, longitude_deg: 10.75 });
    system.spawn("gnss_b", GNSS_B, Receiver { latitude_deg: 59.92, longitude_deg: 10.76 });
    system.spawn("navigator", NAVIGATOR, Navigator.with(|params| params.gnss = GNSS_A));
    system.spawn("operator", OPERATOR, Operator);
    system.spawn("monitor_a", MONITOR_A, Monitor { receiver: GNSS_A });
    system.spawn("monitor_b", MONITOR_B, Monitor { receiver: GNSS_B });

    thread::sleep(Duration::from_secs(5));
    system.shutdown();
}
