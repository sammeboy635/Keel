//! How long a ping and its pong take, and what slows them down.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use keel_core::prelude::*;
use keel_ping_pong::messages::{PingMsg, PongMsg};
use keel_ping_pong::ponger::{Ponger, PongerCmd};

use crate::busy::{self, Busy};

/// What `report` gives.
pub const HEADER: &str = "A PING AND ITS PONG, in us        there there+back  slowest";

/// Pings for each measurement.
const PINGS: usize = 100;

/// Until the ponger answered, and until the answer was back.
pub type Trip = (Duration, Duration);

events! {
    enum ProberEvent {
        /// Far enough apart for everything about the last ping to have been printed.
        Tick every 50 ms,
        Pong(PongMsg) from bus,
    }
}

/// Times pings, and logs the same two lines for each as the example's pinger.
struct Prober {
    ponger: NodeId,
    trips: mpsc::Sender<Trip>,
}

impl Component for Prober {
    type Event = ProberEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let mut sent = Duration::ZERO;
        let mut count = 0;
        while let Some(event) = ctx.next().await {
            match event {
                ProberEvent::Tick => {
                    count += 1;
                    sent = ctx.now();
                    send!(ctx, self.ponger, PingMsg { timestamp_us: sent, count });
                    log!(ctx, LO, "Sent ping #{count}");
                }
                ProberEvent::Pong(pong) => {
                    let back = ctx.now().saturating_sub(sent);
                    let _ = self.trips.send((pong.timestamp_us.saturating_sub(sent), back));
                    log!(ctx, LO, "Received pong: {} ({count} total)", pong.count);
                }
            }
        }
    }
}

events! {
    enum PrinterEvent {
        Line(Msg<LogPacket>) from all,
    }
}

/// Hears every log line, but only prints them if told to.
struct Printer {
    print: bool,
}

impl Component for Printer {
    type Event = PrinterEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        while let Some(event) = ctx.next().await {
            match event {
                PrinterEvent::Line(line) if self.print => {
                    let (time, severity) = (line.at.as_secs_f64(), line.severity);
                    println!("{time:.3} {severity} {}: {}", ctx.name(&line), line.message);
                }
                PrinterEvent::Line(_) => {}
            }
        }
    }
}

nodes! {
    PRINTER,
    PONGER,
    PROBER,
    BUSY_A,
    BUSY_B,
}

/// Nothing else runs.
pub fn alone() -> Vec<Trip> {
    through_keel(|_| {})
}

/// With a component that hears every log line, and prints them if `print`.
pub fn with_log(print: bool) -> Vec<Trip> {
    through_keel(|system| {
        system.spawn("printer", PRINTER, Printer { print });
    })
}

/// With a component for each thread that always has more to do, a millisecond at a time.
pub fn behind_busy() -> Vec<Trip> {
    through_keel(|system| {
        for (name, id) in [("busy_a", BUSY_A), ("busy_b", BUSY_B)] {
            // How many it handled doesn't matter here.
            let (handled, _) = mpsc::channel();
            system.spawn(name, id, Busy { work: Duration::from_millis(1), handled });
            busy::start(system, id);
        }
    })
}

/// `others` spawns what runs besides the ponger and the prober.
fn through_keel(others: impl FnOnce(&mut System)) -> Vec<Trip> {
    let mut system = System::new(Clock::os());
    others(&mut system);
    system.spawn("ponger", PONGER, Ponger);
    system.send(PONGER, PongerCmd::Start);
    let (trips, results) = mpsc::channel();
    system.spawn("prober", PROBER, Prober { ponger: PONGER, trips });
    let results = results.iter().take(PINGS).collect();
    system.shutdown();
    results
}

/// The least it could be: two threads and two channels, without keel.
pub fn through_channels() -> Vec<Trip> {
    let (ping, pings) = mpsc::channel();
    let (pong, pongs) = mpsc::channel();
    let ponger = thread::spawn(move || {
        for () in pings {
            let _ = pong.send(Instant::now());
        }
    });
    let trips = (0..PINGS)
        .map(|_| {
            thread::sleep(Duration::from_millis(10));
            let sent = Instant::now();
            ping.send(()).unwrap();
            let answered = pongs.recv().unwrap();
            (answered - sent, sent.elapsed())
        })
        .collect();
    drop(ping);
    ponger.join().unwrap();
    trips
}

pub fn print_one_line() -> Vec<Trip> {
    (0..PINGS)
        .map(|n| {
            thread::sleep(Duration::from_millis(20));
            let start = Instant::now();
            println!("{n:>5} LO aux_pinger: Received pong: 101 (1 total)");
            (Duration::ZERO, start.elapsed())
        })
        .collect()
}

/// One line of the table under `HEADER`, in microseconds.
pub fn report(what: &str, trips: Vec<Trip>) -> String {
    let (mut there, mut back): (Vec<_>, Vec<_>) = trips.into_iter().unzip();
    there.sort();
    back.sort();
    let (half, last) = (PINGS / 2, PINGS - 1);
    let [there, usual, slowest] = [there[half], back[half], back[last]].map(|t| t.as_micros());
    format!("{what:<30} {there:>7} {usual:>10} {slowest:>8}")
}
