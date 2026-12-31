//! Tests of the framework from the outside. Unit tests of private code live next to it.

use std::sync::{mpsc, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use keel_core::bus::Bus;
use keel_core::hub::InstanceStopped;
use keel_core::prelude::*;

commands! {
    enum WorkerCmd {
        1 Start => "Start working",
        2 Send { count: u32 = 0 } => "Send something",
    }
}

events! {
    enum WorkerEvent {
        Cmd(WorkerCmd) to self,
        Recorded(Msg) from all,
        Tick,
    }
}

/// Does nothing until shutdown.
struct Idle;

impl Component for Idle {
    type Event = WorkerEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        while ctx.next().await.is_some() {}
    }
}

/// Gives its handle and its end of the bus, then does nothing.
struct Reachable {
    reached: mpsc::Sender<(Handle, Bus)>,
    /// Until shutdown. Otherwise it stops at once.
    stays: bool,
}

impl Component for Reachable {
    type Event = WorkerEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        self.reached.send((ctx.handle(), ctx.bus.clone())).unwrap();
        while self.stays && ctx.next().await.is_some() {}
    }
}

/// Passes on every log line.
struct Listener(mpsc::Sender<Msg<LogPacket>>);

impl Component for Listener {
    type Event = WorkerEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        while let Some(event) = ctx.next().await {
            if let WorkerEvent::Recorded(message) = event {
                if let Some(line) = message.open::<LogPacket>() {
                    let _ = self.0.send(line);
                }
            }
        }
    }
}

#[test]
fn log_packet_proto3_roundtrip() {
    let pkt = LogPacket {
        name: "ReceivedPong".into(),
        severity: Severity::HI,
        message: "Received pong: 43 (5 proto bytes)".into(),
    };
    let wire = pkt.to_bytes();
    assert_eq!(LogPacket::decode(&wire).unwrap(), pkt);
}

#[test]
fn typed_commands_are_checked_and_sent() {
    let mut system = System::new(Clock::os());
    let messages = system.tap();
    let (reached, reach) = mpsc::channel();
    system.spawn("worker", 1, Reachable { reached, stays: true });
    let (worker, bus) = reach.recv().unwrap();
    let run = |line: &str| {
        let words: Vec<&str> = line.split_whitespace().collect();
        worker.command(&bus, &words).map_err(|e| e.to_string())
    };
    run("send 7").unwrap();
    run("send").unwrap();

    let usage = "Usage: worker send [count: u32 = 0]";
    assert_eq!(run("send x").unwrap_err(), format!("Invalid u32 for count: x\n{usage}"));
    assert_eq!(run("send 1 2").unwrap_err(), format!("Unexpected argument: 2\n{usage}"));
    assert!(run("quit").is_err());
    assert!(run("").is_err());
    assert!(system.send(1, WorkerCmd::Start));
    system.shutdown();

    let sent: Vec<_> = messages.iter().filter_map(|message| message.decode::<WorkerCmd>()).collect();
    assert_eq!(sent, [WorkerCmd::Send { count: 7 }, WorkerCmd::Send { count: 0 }, WorkerCmd::Start]);
}

#[test]
fn a_command_for_a_stopped_instance_is_logged() {
    let mut system = System::new(Clock::os());
    let messages = system.tap();
    let (reached, reach) = mpsc::channel();
    system.spawn("worker", 1, Reachable { reached, stays: false });
    let (worker, bus) = reach.recv().unwrap();
    let mut messages = messages.iter();
    assert!(messages.any(|message| message.decode() == Some(InstanceStopped { id: 1 })));
    worker.command(&bus, &["start"]).unwrap();
    let mut lines = messages.filter_map(|message| message.decode::<LogPacket>());
    assert_eq!(lines.next().unwrap().message, "No node 1 (WorkerCmd_Start from worker)");
    system.shutdown();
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

#[test]
#[should_panic(expected = "worker can't have node ID 0")]
fn node_id_zero_is_rejected() {
    System::new(Clock::os()).spawn("worker", ALL_NODES, Idle);
}

/// Reports the time of each tick of a ten-second timer.
struct Metronome(mpsc::Sender<Duration>);

impl Component for Metronome {
    type Event = WorkerEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let timer = ctx.timer(|| WorkerEvent::Tick);
        ctx.start(&timer, Duration::from_secs(10));
        while let Some(event) = ctx.next().await {
            if let WorkerEvent::Tick = event {
                log!(ctx, DIAG, "Tick");
                let _ = self.0.send(ctx.now());
            }
        }
    }
}

const HOUR_US: u64 = 3_600_000_000;

/// Starts at one hour, once it's sped up 1000 times.
fn late_now_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    HOUR_US / 1000 + START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

#[test]
fn custom_clock_drives_timers_and_timestamps() {
    let mut system = System::new(Clock { now_us: late_now_us, speed: 1000 });
    let (lines_tx, lines) = mpsc::channel();
    system.spawn("listener", 2, Listener(lines_tx));
    let (tx, rx) = mpsc::channel();
    system.spawn("metronome", 1, Metronome(tx));

    // Thirty seconds on this clock, about 30 ms of real time.
    let times: Vec<Duration> = (0..3)
        .map(|_| rx.recv_timeout(Duration::from_secs(5)).unwrap())
        .collect();
    assert!(times[0] >= Duration::from_micros(HOUR_US + 10_000_000), "{times:?}");
    assert!(times[2].saturating_sub(times[0]) >= Duration::from_secs(10), "{times:?}");
    system.shutdown();
    let tick = lines.iter().find(|line| line.message == "Tick").unwrap();
    assert!(tick.at >= Duration::from_micros(HOUR_US), "{tick:?}");
}

#[test]
fn stopped_custom_clock_fires_nothing_and_does_not_block_shutdown() {
    let mut system = System::new(Clock { now_us: || 0, speed: 1 });
    let (tx, rx) = mpsc::channel();
    system.spawn("metronome", 1, Metronome(tx));
    assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
    system.shutdown();
}

events! {
    enum TimerEvent {
        Fired(&'static str),
        /// Everything sent before this has been handled.
        End,
    }
}

/// Lets each of its timers come due, then changes them before handling anything.
struct Changer(mpsc::Sender<&'static str>);

impl Component for Changer {
    type Event = TimerEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let names = ["kept", "stopped", "reset", "restarted", "revived"];
        let [_kept, stopped, reset, restarted, revived] = names.map(|name| {
            let timer = ctx.timer(move || TimerEvent::Fired(name));
            ctx.start_once(&timer, Duration::from_millis(1));
            timer
        });
        let never_started = ctx.timer(|| TimerEvent::Fired("never started"));
        ctx.reset(&never_started);
        thread::sleep(Duration::from_millis(100));

        ctx.stop(&stopped);
        ctx.reset(&reset);
        ctx.start_once(&restarted, Duration::from_secs(60));
        ctx.stop(&revived);
        ctx.reset(&revived);
        let end = ctx.timer(|| TimerEvent::End);
        ctx.start_once(&end, Duration::from_millis(100));
        while let Some(event) = ctx.next().await {
            match event {
                TimerEvent::Fired(name) => drop(self.0.send(name)),
                TimerEvent::End => return,
            }
        }
    }
}

#[test]
fn changing_a_timer_that_is_already_due_cancels_its_event() {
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

    async fn run(self, mut ctx: Context<Self>) {
        let start = ctx.now();
        let silence = ctx.timer(|| WorkerEvent::Tick);
        ctx.start_once(&silence, Duration::from_millis(200));
        for _ in 0..4 {
            thread::sleep(Duration::from_millis(100));
            ctx.reset(&silence);
        }
        while let Some(event) = ctx.next().await {
            if let WorkerEvent::Tick = event {
                let _ = self.0.send(ctx.now().saturating_sub(start));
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
struct Player(mpsc::Sender<(&'static str, Duration)>);

impl Component for Player {
    type Event = TimerEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let sequence = ctx.sequence();
        ctx.play(&sequence, timetable! {
            60 ms => TimerEvent::Fired("replace"),
            0 ms => TimerEvent::Fired("first"),
            60 ms => TimerEvent::Fired("never"),
        });
        while let Some(event) = ctx.next().await {
            match event {
                TimerEvent::Fired(name) => {
                    let _ = self.0.send((name, ctx.now()));
                    if name == "replace" {
                        // Long enough for the next one to be due, and waiting in the inbox.
                        thread::sleep(Duration::from_millis(50));
                        ctx.play(&sequence, timetable! {
                            0 ms => TimerEvent::Fired("second"),
                            10 ms => TimerEvent::End,
                        });
                    }
                }
                TimerEvent::End => {
                    // Sent, because a failed assertion on this thread wouldn't fail the test.
                    if ctx.is_playing(&sequence) {
                        let _ = self.0.send(("still running", ctx.now()));
                    }
                    return;
                }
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
    assert!(played[1].1.saturating_sub(played[0].1) >= Duration::from_millis(60), "{played:?}");
}

messages! {
    1 Note { 1 n: u32 }
}

/// Hands out what it can do, so that a test can do it instead.
struct Puppet(mpsc::Sender<Bus>);

impl Component for Puppet {
    type Event = WorkerEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let _ = self.0.send(ctx.bus.clone());
        while ctx.next().await.is_some() {}
    }
}

fn spawn_puppet(system: &mut System, name: &'static str, id: NodeId) -> Bus {
    let (tx, rx) = mpsc::channel();
    system.spawn(name, id, Puppet(tx));
    rx.recv_timeout(Duration::from_secs(5)).unwrap()
}

fn set_param((handle, bus): &(Handle, Bus), name: &str, value: &str) {
    handle.set_param(bus, name, Some(value)).unwrap();
}

params! {
    struct FollowerParams {
        node: u32 = 1 => "Who to listen to",
    }
}

events! {
    enum FollowerEvent {
        Chosen(Msg<Note>) from FollowerParams.node,
        Fixed(Msg<Note>) from Follower.fixed,
        Switched on FollowerParams.node,
    }
}

/// Reports which event each note arrived as, who sent it, and its number.
struct Follower {
    fixed: NodeId,
    handle: mpsc::Sender<(Handle, Bus)>,
    heard: mpsc::Sender<(&'static str, NodeId, u32)>,
}

impl Component for Follower {
    type Event = FollowerEvent;
    type Params = FollowerParams;
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let _ = self.handle.send((ctx.handle(), ctx.bus.clone()));
        while let Some(event) = ctx.next().await {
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
    let one = spawn_puppet(&mut system, "one", 1);
    let two = spawn_puppet(&mut system, "two", 2);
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
    handle: mpsc::Sender<(Handle, Bus)>,
    heard: mpsc::Sender<&'static str>,
}

impl Component for Pacer {
    type Event = PacerEvent;
    type Params = PacerParams;
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let _ = self.handle.send((ctx.handle(), ctx.bus.clone()));
        while let Some(event) = ctx.next().await {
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
        Line(Msg<LogPacket>) from all,
        Sent(Msg<Note>) from all,
    }
}

/// Reports every log line and every note, whoever they're for.
struct Auditor(mpsc::Sender<String>);

impl Component for Auditor {
    type Event = AuditorEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        while let Some(event) = ctx.next().await {
            let _ = self.0.send(match event {
                AuditorEvent::Line(line) => format!("{} logged {}", line.source, line.message),
                AuditorEvent::Sent(note) => format!("{} sent {}", note.source, note.n),
            });
        }
    }
}

#[test]
fn from_all_hears_one_type_from_anyone_to_anyone() {
    let mut system = System::new(Clock::os());
    let (tx, rx) = mpsc::channel();
    system.spawn("auditor", 3, Auditor(tx));
    let one = spawn_puppet(&mut system, "one", 1);
    let two = spawn_puppet(&mut system, "two", 2);

    one.log(Severity::LO, "hello");
    // Not addressed to the auditor.
    assert!(one.send(2, &Note { n: 7 }));
    two.log(Severity::LO, "bye");
    system.shutdown();
    let heard: Vec<_> = rx.iter().collect();
    assert_eq!(heard, ["one logged hello", "one sent 7", "two logged bye"]);
}
