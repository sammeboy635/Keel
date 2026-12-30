//! Measures how long a ping and its pong take, and what printing adds:
//! `cargo run --bin latency`. Takes about 20 seconds.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use esp_idf_svc::sys;
use keel_core::prelude::*;
use keel_ping_pong::messages::{PingMsg, PongMsg};
use keel_ping_pong::ponger::{Ponger, PongerCmd, PongerEvent};

/// Pings for each measurement.
const PINGS: usize = 100;

/// Until the ponger answered, and until the answer was back.
type Trip = (Duration, Duration);

events! {
    enum ProberEvent {
        /// Far enough apart for everything about the last ping to have been printed.
        Tick every 50 ms,
        Pong(Msg<PongMsg>) from bus,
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
        Line(Msg<LogPacket>) from log,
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
                    let LogPacket { timestamp_us, severity, module, message, .. } = line.contents;
                    let time = timestamp_us.as_secs_f64();
                    println!("{time:.3} {severity} {module}: {message}");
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
}

/// With no printer, one that hears lines but doesn't print them, or one that does.
fn through_keel(printer: Option<Printer>) -> Vec<Trip> {
    let mut system = System::new(Clock::os());
    if let Some(printer) = printer {
        system.spawn("printer", PRINTER, printer);
    }
    let ponger = system.spawn("ponger", PONGER, Ponger);
    ponger.send(PongerEvent::Cmd(PongerCmd::Start));
    let (trips, results) = mpsc::channel();
    system.spawn("prober", PROBER, Prober { ponger: PONGER, trips });
    let results = results.iter().take(PINGS).collect();
    system.shutdown();
    results
}

/// The least it could be: two threads and two channels, without keel.
fn through_channels() -> Vec<Trip> {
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

fn print_one_line() -> Vec<Trip> {
    (0..PINGS)
        .map(|n| {
            thread::sleep(Duration::from_millis(20));
            let start = Instant::now();
            println!("{n:>5} LO aux_pinger: Received pong: 101 (1 total)");
            (Duration::ZERO, start.elapsed())
        })
        .collect()
}

fn report(what: &str, trips: Vec<Trip>) {
    let (mut there, mut back): (Vec<_>, Vec<_>) = trips.into_iter().unzip();
    there.sort();
    back.sort();
    let (half, last) = (PINGS / 2, PINGS - 1);
    println!(
        "{what:<28} {:>7} {:>9} {:>9}",
        there[half].as_micros(),
        back[half].as_micros(),
        back[last].as_micros(),
    );
}

fn main() {
    // Must come first, or parts of ESP-IDF that Rust needs can be left out.
    sys::link_patches();

    let channels = through_channels();
    let line = print_one_line();
    let alone = through_keel(None);
    let heard = through_keel(Some(Printer { print: false }));
    let printed = through_keel(Some(Printer { print: true }));

    println!("RESULTS in microseconds       there there+back   slowest");
    report("plain channels, no keel", channels);
    report("keel, nobody hears the log", alone);
    report("keel, log heard, not printed", heard);
    report("keel, log printed", printed);
    report("printing one line", line);
    println!("END");
}
