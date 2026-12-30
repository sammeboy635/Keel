//! Measures timer lateness and message speed. Skipped by a plain `cargo test`; run it with
//!
//! `cargo test -p keel-demo --release --test perf -- --ignored --nocapture`
//!
//! It fails if events or messages are lost, or if a result is far worse than expected. The
//! limits are loose because the numbers depend on the machine and what else it is running.

use std::collections::VecDeque;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::{Duration, Instant};

use keel_core::prelude::*;
use keel_ping_pong::messages::{PingMsg, PongMsg};
use keel_ping_pong::pinger::PingerCmd;
use keel_ping_pong::ponger::{Ponger, PongerCmd, PongerEvent};

const TIMEOUT: Duration = Duration::from_secs(60);

events! {
    enum BenchEvent {
        /// Required, but nothing sends one.
        #[allow(dead_code)]
        Cmd(PingerCmd),
        Msg(Message),
        /// The number of the timer that fired.
        Tick(usize),
    }
}

/// One test, not several, so that measurements never run at the same time.
#[test]
#[ignore = "performance: see the top of tests/perf.rs"]
fn perf() {
    println!("\n{:<34} {:>9} {:>9} {:>9}", "", "median", "99%", "worst");

    // What a 1 ms hardware tick costs compared with sleeping until due.
    let ticking = Clock {
        wait_tick: Some(|| thread::sleep(Duration::from_millis(1))),
        ..Clock::os()
    };
    timer_lateness("Timer late: 1 timer", Clock::os(), 1);
    timer_lateness("Timer late: 100 timers", Clock::os(), 100);
    timer_lateness("Timer late: 1 timer, 1 ms tick", ticking, 1);
    round_trip("Ping and pong: 1 at a time", 1, 10_000);
    round_trip("Ping and pong: 10 at a time", 10, 100_000);
    round_trip("Ping and pong: 100 at a time", 100, 200_000);
    round_trip("Ping and pong: 1000 at a time", 1000, 200_000);
    throughput();
    reporting();
}

/// Runs `timers` 10 ms timers for a second and measures how late each event is handled.
fn timer_lateness(name: &str, clock: Clock, timers: usize) {
    const PERIOD: Duration = Duration::from_millis(10);
    const TICKS: usize = 100;

    let mut system = quiet_system(clock);
    let (result, rx) = mpsc::channel();
    system.spawn("ticker", 1, Ticker { period: PERIOD, timers, ticks: timers * TICKS, result });
    let (late, missed) = rx.recv_timeout(TIMEOUT).expect("timers stopped firing");
    system.shutdown();

    let median = report(name, late);
    if missed > 0 {
        println!("  {missed} periods were missed");
    }
    assert!(median < PERIOD / 2, "{name}: median {median:?}");
    assert!(missed <= timers * TICKS / 10, "{name}: missed {missed} periods");
}

struct Ticker {
    period: Duration,
    timers: usize,
    /// Events to wait for, over all timers.
    ticks: usize,
    /// How late each event was, and how many periods had no event.
    result: Sender<(Vec<Duration>, usize)>,
}

impl Component for Ticker {
    type Event = BenchEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, ctx: Context<Self>) {
        let period = self.period.as_micros();
        let mut missed = 0;
        // Each timer, and when its next event is due.
        let mut timers: Vec<_> = (0..self.timers)
            .map(|n| {
                let timer = ctx.timer(move || BenchEvent::Tick(n));
                let due = ctx.now_us() + self.period;
                timer.start(self.period);
                (timer, due)
            })
            .collect();
        let mut late = Vec::with_capacity(self.ticks);

        while let Some(event) = rx.next().await {
            let BenchEvent::Tick(n) = event else { continue };
            let (_, due) = &mut timers[n];
            let us = ctx.now_us().since(*due).as_micros();
            late.push(Duration::from_micros((us % period) as u64));
            missed += (us / period) as usize;
            *due = *due + self.period * (us / period + 1) as u32;
            if late.len() == self.ticks {
                let _ = self.result.send((late, missed));
                return;
            }
        }
    }
}

/// Pings to the real ponger and back: two trips through the bus each. `in_flight` is how many
/// are on their way at once.
fn round_trip(name: &str, in_flight: usize, count: usize) {
    let mut system = quiet_system(Clock::os());
    let ponger = system.spawn("ponger", 1, Ponger);
    ponger.send(PongerEvent::Cmd(PongerCmd::Start));
    let (result, rx) = mpsc::channel();
    let start = Instant::now();
    system.spawn("caller", 2, Caller { dst: ponger.id, in_flight, count, result });
    let times = rx.recv_timeout(TIMEOUT).expect("a ping or pong was lost");
    let rate = count as f64 / start.elapsed().as_secs_f64();
    system.shutdown();

    let median = report(name, times);
    println!("  {rate:.0} round trips per second");
    assert!(median < Duration::from_millis(50), "{name}: median {median:?}");
}

struct Caller {
    dst: NodeId,
    in_flight: usize,
    count: usize,
    result: Sender<Vec<Duration>>,
}

impl Component for Caller {
    type Event = BenchEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, ctx: Context<Self>) {
        let ping = PingMsg { timestamp_us: ctx.now_us(), count: 0 };
        let mut times = Vec::with_capacity(self.count);
        // When each ping on its way was sent. Pongs come back in the same order.
        let mut sent = VecDeque::with_capacity(self.in_flight);
        for _ in 0..self.in_flight {
            sent.push_back(Instant::now());
            send!(ctx, self.dst, ping);
        }

        while let Some(event) = rx.next().await {
            let BenchEvent::Msg(message) = event else { continue };
            if message.decode::<PongMsg>().is_none() {
                continue;
            }
            times.push(sent.pop_front().expect("more pongs than pings").elapsed());
            if times.len() == self.count {
                let _ = self.result.send(times);
                return;
            }
            if times.len() + sent.len() < self.count {
                sent.push_back(Instant::now());
                send!(ctx, self.dst, ping);
            }
        }
    }
}

/// One node sends to another as fast as it can.
fn throughput() {
    const COUNT: u32 = 200_000;

    let mut system = quiet_system(Clock::os());
    let (result, rx) = mpsc::channel();
    let sink = system.spawn("sink", 1, Sink { count: COUNT, result });
    let start = Instant::now();
    system.spawn("flood", 2, Flood { dst: sink.id, count: COUNT });
    let in_order = rx.recv_timeout(TIMEOUT).expect("messages were lost");
    let rate = COUNT as f64 / start.elapsed().as_secs_f64();
    system.shutdown();

    println!("{:<34} {rate:>9.0} per second", "Messages, one way");
    assert!(in_order, "messages arrived out of order");
    assert!(rate > 10_000.0, "{rate:.0} messages per second");
}

struct Flood {
    dst: NodeId,
    count: u32,
}

impl Component for Flood {
    type Event = BenchEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, ctx: Context<Self>) {
        for count in 0..self.count {
            send!(ctx, self.dst, PingMsg { timestamp_us: ctx.now_us(), count });
        }
        while rx.next().await.is_some() {}
    }
}

struct Sink {
    count: u32,
    /// Sent after the last message: whether they all came in order.
    result: Sender<bool>,
}

impl Component for Sink {
    type Event = BenchEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, _ctx: Context<Self>) {
        let mut received = 0;
        let mut in_order = true;
        while let Some(event) = rx.next().await {
            let BenchEvent::Msg(message) = event else { continue };
            let Some(ping) = message.decode::<PingMsg>() else { continue };
            in_order &= ping.count == received;
            received += 1;
            if received == self.count {
                let _ = self.result.send(in_order);
            }
        }
    }
}

/// What telemetry and logging cost the component that calls them.
fn reporting() {
    let mut system = quiet_system(Clock::os());
    let (result, rx) = mpsc::channel();
    system.spawn("reporter", 1, Reporter { result });
    for (name, time) in rx {
        println!("{name:<34} {:>9} each", format!("{} ns", time.as_nanos()));
        assert!(time < Duration::from_micros(100), "{name}: {time:?}");
    }
    system.shutdown();
}

telemetry! {
    struct ReporterTlm {
        on: bool => "A flag",
        a: u32 => "A counter",
        b: u64 => "Another counter",
        c: f64 => "A reading",
        logged: u32, DIAG "Count {logged}" => "A counter with log text",
    }
}

struct Reporter {
    /// The average time of each call.
    result: Sender<(&'static str, Duration)>,
}

impl Component for Reporter {
    type Event = BenchEvent;
    type Params = ();
    type Tlm = ReporterTlm;

    async fn run(self, mut rx: Inbox<Self>, mut ctx: Context<Self>) {
        const COUNT: u32 = 100_000;
        let time = |name, call: &mut dyn FnMut(u32)| {
            let start = Instant::now();
            (1..=COUNT).for_each(call);
            let _ = self.result.send((name, start.elapsed() / COUNT));
        };
        time("Telemetry update", &mut |n| tlm!(ctx, a = n));
        time("Telemetry update with log text", &mut |n| tlm!(ctx, logged = n));
        time("Log line", &mut |n| ctx.log.write(Severity::DIAG, format!("Line {n}")));
        drop(self);
        while rx.next().await.is_some() {}
    }
}

/// Printing would be measured too, so only fatal lines are shown.
fn quiet_system(clock: Clock) -> System {
    System::new(clock)
}

/// Prints one row and returns the median.
fn report(name: &str, mut times: Vec<Duration>) -> Duration {
    times.sort();
    let at = |percent: usize| times[(times.len() - 1) * percent / 100];
    let us = |time: Duration| format!("{:.0} us", time.as_secs_f64() * 1e6);
    println!("{name:<34} {:>9} {:>9} {:>9}", us(at(50)), us(at(99)), us(at(100)));
    at(50)
}
