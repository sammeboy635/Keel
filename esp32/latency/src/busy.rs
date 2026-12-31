//! How many events a component can handle if it always has more to do.

use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use keel_core::prelude::*;
use keel_ping_pong::messages::PingMsg;

/// What `report` gives.
pub const HEADER: &str = "ONE BUSY COMPONENT             us/event   events/s";

/// How long to count for.
const TIME: Duration = Duration::from_secs(2);
/// Messages that go around. Enough for the next to always be there.
const MESSAGES: usize = 50;

const BUSY: NodeId = 1;

events! {
    pub enum BusyEvent {
        Again(PingMsg) to self,
    }
}

/// Sends itself each message again that it handles, so it always has more to do.
pub struct Busy {
    /// How long it takes for each one.
    pub work: Duration,
    /// Gets how many it handled, once it stops.
    pub handled: mpsc::Sender<u32>,
}

impl Component for Busy {
    type Event = BusyEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let own = ctx.address().id;
        let mut count = 0;
        while let Some(BusyEvent::Again(message)) = ctx.next().await {
            let start = Instant::now();
            while start.elapsed() < self.work {}
            count += 1;
            send!(ctx, own, message);
        }
        let _ = self.handled.send(count);
    }
}

/// Gives the `Busy` with this ID its first messages.
pub fn start(system: &System, id: NodeId) {
    for _ in 0..MESSAGES {
        system.send(id, PingMsg::default());
    }
}

/// Runs one alone, and says how long each event took, all in all.
pub fn measure(work: Duration) -> Duration {
    let mut system = System::new(Clock::os());
    let (handled, count) = mpsc::channel();
    system.spawn("busy", BUSY, Busy { work, handled });
    start(&system, BUSY);
    let started = Instant::now();
    thread::sleep(TIME);
    // Before it stops, it handles what's left, and counts that too.
    system.shutdown();
    let time = started.elapsed();
    time / count.recv().unwrap_or(0).max(1)
}

/// One line of the table under `HEADER`.
pub fn report(what: &str, each: Duration) -> String {
    let micros = each.as_secs_f64() * 1e6;
    format!("{what:<30} {micros:>8.1} {:>10.0}", 1e6 / micros)
}
