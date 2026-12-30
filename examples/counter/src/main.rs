//! Counts to five, once every half second: `cargo run -p keel-counter`.

use keel_core::prelude::*;

params! {
    pub struct CounterParams {
        period_ms: u32 = 500, 1..=60_000 => "Milliseconds between counts",
    }
}

telemetry! {
    pub struct CounterTlm {
        count: u32, HI "Counted to {count}" => "Counts so far",
    }
}

commands! {
    pub enum CounterCmd {
        1 Reset => "Start again from 0",
    }
}

events! {
    pub enum CounterEvent {
        Cmd(CounterCmd),
        Tick every CounterParams.period_ms ms,
    }
}

struct Counter;

impl Component for Counter {
    type Event = CounterEvent;
    type Params = CounterParams;
    type Tlm = CounterTlm;

    async fn run(self, mut rx: Inbox<Self>, mut ctx: Context<Self>) {
        while let Some(event) = rx.next().await {
            match event {
                CounterEvent::Cmd(CounterCmd::Reset) => tlm!(ctx, count = 0),
                CounterEvent::Tick => {
                    tlm!(ctx, count += 1);
                    if ctx.tlm.count == 5 {
                        ctx.quit();
                    }
                }
            }
        }
    }
}

events! {
    enum PrinterEvent {
        Recorded(Message),
    }
}

/// Prints the log, because keel itself prints nothing.
struct Printer;

impl Component for Printer {
    type Event = PrinterEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, _ctx: Context<Self>) {
        while let Some(event) = rx.next().await {
            match event {
                PrinterEvent::Recorded(message) => {
                    if let Some(line) = message.decode::<LogPacket>() {
                        let (time, severity) = (line.timestamp_us, line.severity);
                        println!("{time} {severity} {}: {}", line.module, line.message);
                    }
                }
            }
        }
    }
}

fn main() {
    let mut system = System::new(Clock::os());
    system.spawn("printer", 0, Printer);
    system.spawn("counter", 1, Counter);
    system.wait();
    system.shutdown();
}
