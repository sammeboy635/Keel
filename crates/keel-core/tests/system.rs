//! Tests of the framework from the outside. Unit tests of private code live next to it.

use std::sync::{mpsc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use keel_core::bus::Port;
use keel_core::log::Emitter;
use keel_core::prelude::*;

commands! {
    enum WorkerCmd {
        1 Start => "Start working",
        2 Send { count: u32 = 0 } => "Send something",
    }
}

events! {
    enum WorkerEvent {
        Cmd(WorkerCmd),
        Recorded(Message),
        Tick,
    }
}

/// Does nothing until shutdown.
struct Idle;

impl Component for Idle {
    type Event = WorkerEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, _ctx: Context<Self>) {
        while rx.next().await.is_some() {}
    }
}

/// Passes on every log line.
struct Listener(mpsc::Sender<LogPacket>);

impl Component for Listener {
    type Event = WorkerEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, _ctx: Context<Self>) {
        while let Some(event) = rx.next().await {
            if let WorkerEvent::Recorded(message) = event {
                if let Some(line) = message.decode::<LogPacket>() {
                    let _ = self.0.send(line);
                }
            }
        }
    }
}

#[test]
fn log_packet_proto3_roundtrip() {
    let pkt = LogPacket {
        timestamp_us: Micros(123_456),
        module: "pinger".into(),
        name: "ReceivedPong".into(),
        severity: Severity::HI,
        message: "Received pong: 43 (5 proto bytes)".into(),
    };
    let wire = pkt.to_bytes();
    assert_eq!(LogPacket::decode(&wire).unwrap(), pkt);
}

#[test]
fn handles_parse_commands_and_send_them() {
    let (tx, rx) = mpsc::channel();
    let worker = Handle::new("worker", 1, |_| false)
        .with_commands(move |cmd| tx.send(WorkerEvent::Cmd(cmd)).is_ok());
    let run = |line: &str| {
        let words: Vec<&str> = line.split_whitespace().collect();
        worker.command(&words).map_err(|e| e.to_string())
    };
    let received = || match rx.try_recv() {
        Ok(WorkerEvent::Cmd(cmd)) => Some(cmd),
        _ => None,
    };

    run("send 7").unwrap();
    assert_eq!(received(), Some(WorkerCmd::Send { count: 7 }));
    run("send").unwrap();
    assert_eq!(received(), Some(WorkerCmd::Send { count: 0 }));

    let usage = "Usage: worker send [count: u32 = 0]";
    assert_eq!(run("send x").unwrap_err(), format!("Invalid u32 for count: x\n{usage}"));
    assert_eq!(run("send 1 2").unwrap_err(), format!("Unexpected argument: 2\n{usage}"));
    assert!(run("quit").is_err());
    assert!(run("").is_err());
    assert_eq!(received(), None);

    drop(rx);
    assert_eq!(run("start").unwrap_err(), "Module is not running: worker");
}

#[test]
#[should_panic(expected = "duplicate instance name: worker")]
fn duplicate_instance_names_are_rejected() {
    let mut system = System::new(Clock::os());
    system.spawn("worker", 1, Idle);
    system.spawn("worker", 2, Idle);
}

#[test]
#[should_panic(expected = "duplicate node ID 1: worker and other")]
fn duplicate_node_ids_are_rejected() {
    let mut system = System::new(Clock::os());
    system.spawn("worker", 1, Idle);
    system.spawn("other", 1, Idle);
}

/// Reports the time of each tick of a ten-second timer.
struct Metronome(mpsc::Sender<Micros>);

impl Component for Metronome {
    type Event = WorkerEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, ctx: Context<Self>) {
        let timer = ctx.timer(|| WorkerEvent::Tick);
        timer.start(Duration::from_secs(10));
        while let Some(event) = rx.next().await {
            if let WorkerEvent::Tick = event {
                log!(ctx, DIAG, "Tick");
                let _ = self.0.send(ctx.now_us());
            }
        }
    }
}

const HOUR_US: u64 = 3_600_000_000;

/// Starts at one hour and runs 1000 times faster than real time.
fn fast_now_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    HOUR_US + START.get_or_init(Instant::now).elapsed().as_micros() as u64 * 1000
}

#[test]
fn custom_clock_drives_timers_and_timestamps() {
    let clock = Clock {
        now_us: fast_now_us,
        wait_tick: Some(|| thread::sleep(Duration::from_millis(1))),
    };
    let mut system = System::new(clock);
    let (lines_tx, lines) = mpsc::channel();
    system.spawn("listener", 0, Listener(lines_tx));
    let (tx, rx) = mpsc::channel();
    system.spawn("metronome", 1, Metronome(tx));

    // Thirty seconds on this clock, about 30 ms of real time.
    let times: Vec<Micros> = (0..3)
        .map(|_| rx.recv_timeout(Duration::from_secs(5)).unwrap())
        .collect();
    assert!(times[0] >= Micros(HOUR_US + 10_000_000), "{times:?}");
    assert!(times[2].since(times[0]) >= Duration::from_secs(10), "{times:?}");
    system.shutdown();
    let tick = lines.iter().find(|line| line.message == "Tick").unwrap();
    assert!(tick.timestamp_us >= Micros(HOUR_US), "{tick:?}");
}

#[test]
fn stopped_custom_clock_fires_nothing_and_does_not_block_shutdown() {
    let clock = Clock {
        now_us: || 0,
        wait_tick: Some(|| loop {
            thread::park()
        }),
    };
    let mut system = System::new(clock);
    let (tx, rx) = mpsc::channel();
    system.spawn("metronome", 1, Metronome(tx));
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
    system.shutdown();
}

events! {
    enum TimerEvent {
        Cmd(WorkerCmd),
        Fired(&'static str),
        /// Everything sent before this has been handled.
        End,
    }
}

/// Lets each of its timers fire into the inbox, then changes them before handling anything.
struct Changer(mpsc::Sender<&'static str>);

impl Component for Changer {
    type Event = TimerEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, ctx: Context<Self>) {
        let timer = |name| {
            let timer = ctx.timer(move || TimerEvent::Fired(name));
            timer.start_once(Duration::from_millis(1));
            timer
        };
        let _kept = timer("kept");
        let (stopped, dropped) = (timer("stopped"), timer("dropped"));
        let (reset, restarted) = (timer("reset"), timer("restarted"));
        let revived = timer("revived");
        ctx.timer(|| TimerEvent::Fired("never started")).reset();
        thread::sleep(Duration::from_millis(100));

        stopped.stop();
        drop(dropped);
        reset.reset();
        restarted.start_once(Duration::from_secs(60));
        revived.stop();
        revived.reset();
        let end = ctx.timer(|| TimerEvent::End);
        end.start_once(Duration::from_millis(100));
        while let Some(event) = rx.next().await {
            match event {
                TimerEvent::Fired(name) => drop(self.0.send(name)),
                TimerEvent::End => return,
                TimerEvent::Cmd(_) => {}
            }
        }
    }
}

#[test]
fn changing_a_timer_discards_its_events_that_were_already_waiting() {
    let mut system = System::new(Clock::os());
    let (tx, rx) = mpsc::channel();
    system.spawn("changer", 1, Changer(tx));
    let mut fired: Vec<_> = rx.iter().collect();
    system.shutdown();
    fired.sort();
    assert_eq!(fired, ["kept", "reset", "revived"]);
}

/// Resets its timer several times, each before it's due, then reports how long it took to fire.
struct Watchdog(mpsc::Sender<Duration>);

impl Component for Watchdog {
    type Event = WorkerEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, ctx: Context<Self>) {
        let start_us = ctx.now_us();
        let silence = ctx.timer(|| WorkerEvent::Tick);
        silence.start_once(Duration::from_millis(200));
        for _ in 0..4 {
            thread::sleep(Duration::from_millis(100));
            silence.reset();
        }
        while let Some(event) = rx.next().await {
            if let WorkerEvent::Tick = event {
                let _ = self.0.send(ctx.now_us().since(start_us));
            }
        }
    }
}

#[test]
fn reset_counts_again_from_zero() {
    let mut system = System::new(Clock::os());
    let (tx, rx) = mpsc::channel();
    system.spawn("watchdog", 1, Watchdog(tx));
    let took = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(took >= Duration::from_millis(600), "{took:?}");
    system.shutdown();
}

/// Plays a timetable, and replaces it with another partway through.
struct Player(mpsc::Sender<(&'static str, Micros)>);

impl Component for Player {
    type Event = TimerEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, ctx: Context<Self>) {
        let sequence = ctx.sequence();
        sequence.start(timetable! {
            60 ms => TimerEvent::Fired("replace"),
            0 ms => TimerEvent::Fired("first"),
            60 ms => TimerEvent::Fired("never"),
        });
        while let Some(event) = rx.next().await {
            match event {
                TimerEvent::Fired(name) => {
                    let _ = self.0.send((name, ctx.now_us()));
                    if name == "replace" {
                        // Long enough for the next one to be due, and waiting in the inbox.
                        thread::sleep(Duration::from_millis(50));
                        sequence.start(timetable! {
                            0 ms => TimerEvent::Fired("second"),
                            10 ms => TimerEvent::End,
                        });
                    }
                }
                TimerEvent::End => {
                    // Sent, because a failed assertion on this thread wouldn't fail the test.
                    if sequence.is_running() {
                        let _ = self.0.send(("still running", ctx.now_us()));
                    }
                    return;
                }
                TimerEvent::Cmd(_) => {}
            }
        }
    }
}

#[test]
fn a_sequence_plays_in_order_of_time_until_it_is_replaced() {
    let mut system = System::new(Clock::os());
    let (tx, rx) = mpsc::channel();
    system.spawn("player", 1, Player(tx));
    let played: Vec<_> = rx.iter().collect();
    system.shutdown();
    let names: Vec<_> = played.iter().map(|(name, _)| *name).collect();
    assert_eq!(names, ["first", "replace", "second"]);
    assert!(played[1].1.since(played[0].1) >= Duration::from_millis(60), "{played:?}");
}

messages! {
    1 Note { 1 n: u32 }
}

/// Hands out what it can do, so that a test can do it instead.
struct Puppet(mpsc::Sender<(Port, Emitter)>);

impl Component for Puppet {
    type Event = WorkerEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, ctx: Context<Self>) {
        let _ = self.0.send((ctx.bus.clone(), ctx.log.clone()));
        while rx.next().await.is_some() {}
    }
}

fn spawn_puppet(system: &mut System, name: &'static str, id: NodeId) -> (Port, Emitter) {
    let (tx, rx) = mpsc::channel();
    system.spawn(name, id, Puppet(tx));
    rx.recv_timeout(Duration::from_secs(5)).unwrap()
}

fn set_param(handle: &Handle, name: &'static str, value: &'static str) {
    assert!(handle.call(move |host| drop(host.set_param(name, Some(value)).unwrap())));
}

params! {
    struct FollowerParams {
        node: u32 = 1 => "Who to listen to",
    }
}

events! {
    enum FollowerEvent {
        Chosen(Note) from FollowerParams.node,
        Fixed(Note) from Follower.fixed,
        Switched on FollowerParams.node,
    }
}

/// Reports which event each note arrived as, who sent it, and its number.
struct Follower {
    fixed: NodeId,
    handle: mpsc::Sender<Handle>,
    heard: mpsc::Sender<(&'static str, NodeId, u32)>,
}

impl Component for Follower {
    type Event = FollowerEvent;
    type Params = FollowerParams;
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, ctx: Context<Self>) {
        let _ = self.handle.send(ctx.handle());
        while let Some(event) = rx.next().await {
            let _ = self.heard.send(match event {
                FollowerEvent::Chosen(note) => ("chosen", note.src, note.n),
                FollowerEvent::Fixed(note) => ("fixed", note.src, note.n),
                FollowerEvent::Switched => ("switched", ctx.params().node, 0),
            });
        }
    }
}

#[test]
fn from_a_param_or_field_hears_only_that_node() {
    let mut system = System::new(Clock::os());
    let (one, _) = spawn_puppet(&mut system, "one", 1);
    let (two, _) = spawn_puppet(&mut system, "two", 2);
    let (handle, handles) = mpsc::channel();
    let (heard, rx) = mpsc::channel();
    system.spawn("follower", 3, Follower { fixed: 2, handle, heard });
    let wait = Duration::from_secs(5);
    let follower = handles.recv_timeout(wait).unwrap();
    let hear = |count| (0..count).map(|_| rx.recv_timeout(wait).unwrap()).collect::<Vec<_>>();
    let send_both = |n| {
        assert!(one.send(ALL_NODES, &Note { n }));
        assert!(two.send(ALL_NODES, &Note { n }));
    };

    send_both(10);
    assert_eq!(hear(2), [("chosen", 1, 10), ("fixed", 2, 10)]);

    set_param(&follower, "node", "2");
    assert_eq!(hear(1), [("switched", 2, 0)]);
    send_both(20);
    assert_eq!(hear(2), [("chosen", 2, 20), ("fixed", 2, 20)]);

    set_param(&follower, "node", "0");
    assert_eq!(hear(1), [("switched", 0, 0)]);
    send_both(30);
    assert_eq!(hear(3), [("chosen", 1, 30), ("chosen", 2, 30), ("fixed", 2, 30)]);

    system.shutdown();
    assert_eq!(rx.iter().next(), None);
}

params! {
    struct PacerParams {
        period_ms: u32 = 60_000 => "Time between ticks (0 = never)",
    }
}

events! {
    enum PacerEvent {
        Tick every PacerParams.period_ms ms,
        Changed on PacerParams.period_ms,
    }
}

/// Reports what arrives.
struct Pacer {
    handle: mpsc::Sender<Handle>,
    heard: mpsc::Sender<&'static str>,
}

impl Component for Pacer {
    type Event = PacerEvent;
    type Params = PacerParams;
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, ctx: Context<Self>) {
        let _ = self.handle.send(ctx.handle());
        while let Some(event) = rx.next().await {
            let _ = self.heard.send(match event {
                PacerEvent::Tick => "tick",
                PacerEvent::Changed => "changed",
            });
        }
    }
}

#[test]
fn every_follows_its_param() {
    let mut system = System::new(Clock::os());
    let (handle, handles) = mpsc::channel();
    let (heard, rx) = mpsc::channel();
    system.spawn("pacer", 1, Pacer { handle, heard });
    let wait = Duration::from_secs(5);
    let pacer = handles.recv_timeout(wait).unwrap();

    // Without a restart, the first tick would take a minute.
    set_param(&pacer, "period_ms", "5");
    let heard: Vec<_> = (0..3).map(|_| rx.recv_timeout(wait).unwrap()).collect();
    assert_eq!(heard, ["changed", "tick", "tick"]);

    set_param(&pacer, "period_ms", "0");
    while rx.recv_timeout(wait).unwrap() != "changed" {}
    assert!(rx.recv_timeout(Duration::from_millis(100)).is_err(), "zero stops it");
    system.shutdown();
}

events! {
    enum AuditorEvent {
        Line(LogPacket) from log,
        Sent(Note) from log,
    }
}

/// Reports every log line and every note, whoever they're for.
struct Auditor(mpsc::Sender<String>);

impl Component for Auditor {
    type Event = AuditorEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, _ctx: Context<Self>) {
        while let Some(event) = rx.next().await {
            let _ = self.0.send(match event {
                AuditorEvent::Line(line) => format!("{} logged {}", line.source, line.message.message),
                AuditorEvent::Sent(note) => format!("{} sent {}", note.source, note.n),
            });
        }
    }
}

#[test]
fn from_log_hears_one_type_from_anyone_to_anyone() {
    let mut system = System::new(Clock::os());
    let (tx, rx) = mpsc::channel();
    system.spawn("auditor", 3, Auditor(tx));
    let (one, one_log) = spawn_puppet(&mut system, "one", 1);
    let (_, two_log) = spawn_puppet(&mut system, "two", 2);

    one_log.write(Severity::LO, "hello");
    // Not addressed to the auditor.
    assert!(one.send(2, &Note { n: 7 }));
    two_log.write(Severity::LO, "bye");
    system.shutdown();
    let heard: Vec<_> = rx.iter().collect();
    assert_eq!(heard, ["one logged hello", "one sent 7", "two logged bye"]);
}
