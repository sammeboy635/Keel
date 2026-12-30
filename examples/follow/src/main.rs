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
                    set(&handles, "gnss_a", "period_ms", "1000");
                    set(&handles, "gnss_b", "period_ms", "1000");
                }
                OperatorEvent::Switch => set(&handles, "navigator", "gnss", "2"),
            }
        }
    }
}

fn set(handles: &[Handle], instance: &str, param: &'static str, value: &'static str) {
    for handle in handles.iter().filter(|handle| handle.name == instance) {
        handle.call(move |host| {
            if let Err(error) = host.set_param(param, Some(value)) {
                log!(host, WARN, "Can't set {param}: {error}");
            }
        });
    }
}

events! {
    enum PrinterEvent {
        Line(LogPacket) from log,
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
                    let LogPacket { timestamp_us, severity, module, message, .. } = line.message;
                    let time = timestamp_us.as_secs_f64();
                    println!("{time:.3} {severity} {module}: {message}");
                }
            }
        }
    }
}

fn main() {
    let mut system = System::new(Clock::os());
    // First, so it doesn't miss anything.
    system.spawn("printer", 0, Printer);
    let gnss_a = system.spawn("gnss_a", 1, Receiver { latitude_deg: 59.91, longitude_deg: 10.75 });
    let gnss_b = system.spawn("gnss_b", 2, Receiver { latitude_deg: 59.92, longitude_deg: 10.76 });
    system.spawn("navigator", 3, Navigator);
    system.spawn("operator", 4, Operator);
    system.spawn("monitor_a", 5, Monitor { receiver: gnss_a.id });
    system.spawn("monitor_b", 6, Monitor { receiver: gnss_b.id });

    thread::sleep(Duration::from_secs(5));
    system.shutdown();
}
