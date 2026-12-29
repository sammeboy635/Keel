//! Counts to five, once every half second: `cargo run -p keel-counter`.

use std::time::Duration;

use keel_core::prelude::*;

params! {
    pub struct CounterParams {
        period_ms: u32 = 500, 1..=60_000 => "Milliseconds between counts",
    }
}

tlm! {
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
        ParamChanged(&'static str),
        Tick,
    }
}

struct Counter;

impl Component for Counter {
    type Event = CounterEvent;
    type Params = CounterParams;
    type Tlm = CounterTlm;

    fn run(self, rx: Inbox<Self>, mut ctx: Context<Self>) {
        let timer = ctx.timer(|| CounterEvent::Tick);
        let start = |ctx: &Context<Self>| {
            timer.every(Duration::from_millis(ctx.params().period_ms.into()));
        };
        start(&ctx);
        for event in rx {
            match event {
                CounterEvent::Cmd(CounterCmd::Reset) => ctx.tlm.update(|t| t.count = 0),
                CounterEvent::ParamChanged(_) => start(&ctx),
                CounterEvent::Tick => {
                    ctx.tlm.update(|t| t.count += 1);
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
        Cmd(PrinterCmd),
        Recorded(Recorded),
    }
}

commands! {
    enum PrinterCmd {
        1 Stop => "Stop printing",
    }
}

/// Prints the log, because keel itself prints nothing.
struct Printer;

impl Component for Printer {
    type Event = PrinterEvent;
    type Params = ();
    type Tlm = ();

    fn run(self, rx: Inbox<Self>, _ctx: Context<Self>) {
        for event in rx {
            match event {
                PrinterEvent::Cmd(PrinterCmd::Stop) => return,
                PrinterEvent::Recorded(item) => {
                    if let (To::Log, Ok(line)) = (item.to, LogPacket::decode(&item.payload)) {
                        let seconds = line.timestamp_us as f64 / 1e6;
                        println!("{seconds:.3} {} {}: {}", line.severity, line.module, line.message);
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
