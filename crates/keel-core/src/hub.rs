//! Runs every component on a fixed number of threads, by sending the component itself to a thread.
//!
//! The hub's own thread holds the components that are waiting. When something arrives for one, or its
//! timer is due, the hub sends it to a free thread. That runs it until `ctx.next()` has
//! nothing left for it, or its turn of a millisecond is over, and sends it back. If there's more for it,
//! it gets in line behind the others. So a component is only ever in one place, with everything it owns,
//! and never needs a lock.
//!
//! One that isn't back after a while is stuck in an event, and the hub tells everyone.
//!
//! Everything that components send goes through the hub too. It therefore knows when nobody has
//! anything left to do, which is when a simulation can skip to the next timer.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::mem;
use std::panic::{self, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::task::{self, Waker};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::clock::{Clock, Time};
use super::entry::{LogPacket, Severity};
use super::events::Nodes;
use super::messages::{Contents, Msg};
use super::router::{Listener, NodeId, Router, Subscription, ALL_NODES};

/// How many threads run components, unless `System::threads` says otherwise.
const THREADS: usize = 2;

/// How long a component can take for one event before it counts as stuck. In real time.
const STUCK_AFTER: Duration = Duration::from_secs(1);

crate::messages! { keel:
    /// The hub sends this to everyone when an instance has taken a second for one event.
    4 InstanceStuck { 1 id: NodeId }
    /// It was stuck, but is done with that event.
    5 InstanceRecovered { 1 id: NodeId }
    /// Its `run` returned or panicked. Not sent during shutdown, when they all do.
    6 InstanceStopped { 1 id: NodeId }
    /// Each new instance's first message, sent for it before it runs. `ctx.handles` already has it by then.
    /// Those that started before a component aren't announced to it, but are in its `ctx.handles`.
    7 InstanceStarted { 1 id: NodeId }
}

/// A component's `run`, stopped at the event it's waiting for.
type Paused = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Hands a thread a component to run, and its ID. Dropping this ends the thread.
type Worker = Sender<(NodeId, Paused)>;

/// Everything that the hub's thread reacts to.
pub(super) enum HubMsg {
    /// What a component sent.
    Message(Msg),
    /// Someone new who hears messages.
    Listen(Listener),
    /// This event of the node `id` only hears `from` now.
    Follow { id: NodeId, event: usize, from: Vec<Subscription> },
    /// From now on, components are stopping.
    Closing,
    /// The threads that run components.
    Threads(Vec<Worker>),
    /// A new component, and its ID.
    Join(NodeId, Paused),
    /// Something arrived for this component.
    Wake(NodeId),
    /// This component is about to wait, until this time if it has a timer.
    Wait(NodeId, Option<Duration>),
    /// A thread is free again. It sends the component back unless that has finished.
    Back { thread: usize, id: NodeId, component: Option<Paused> },
    Advance(Advance),
    Sync(Sender<()>),
    Stop,
}

/// How far a simulation may skip ahead. Without one, this does nothing.
pub(super) enum Advance {
    /// Components wait, and time stands still. It starts like this.
    Hold,
    /// Until this time. Then it says so and holds.
    Until(Duration, Sender<()>),
    /// As far as the timers go.
    Freely,
    /// Components run, but time stands still.
    Frozen,
}

/// One component's place in the hub, for telling the hub about it.
#[derive(Clone)]
pub(super) struct Seat {
    id: NodeId,
    hub: Sender<HubMsg>,
}

impl Seat {
    /// Sends a message for the component. `false` if the system has shut down.
    pub fn send(&self, message: Msg) -> bool {
        self.hub.send(HubMsg::Message(message)).is_ok()
    }

    /// From now on, `event` only hears what's in `from`.
    pub fn follow(&self, event: usize, from: Vec<Subscription>) {
        let _ = self.hub.send(HubMsg::Follow { id: self.id, event, from });
    }

    /// Has the component run, because something arrived for it.
    pub fn wake(&self) {
        let _ = self.hub.send(HubMsg::Wake(self.id));
    }

    /// Says that the component is about to wait, and when its next timer is due.
    pub fn wait(&self, due: Option<Duration>) {
        let _ = self.hub.send(HubMsg::Wait(self.id, due));
    }
}

/// Owns the hub's thread.
pub struct Hub {
    time: Time,
    tx: Sender<HubMsg>,
    thread: JoinHandle<()>,
    /// How many threads to start for the first component. `None` once they have been.
    threads: Option<usize>,
}

impl Hub {
    /// A hub without components, which only passes on messages.
    pub fn new(clock: Clock) -> Self {
        Self::start(Time::Real(clock))
    }

    pub(super) fn start(time: Time) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut state = State {
            rx,
            router: Router::new(),
            components: BTreeMap::new(),
            ready: VecDeque::new(),
            checked: Duration::ZERO,
            threads: Vec::new(),
            free: Vec::new(),
            time: time.clone(),
            advance: Advance::Hold,
        };
        let thread = thread::Builder::new().name("keel-hub".to_string()).spawn(move || state.run());
        Self {
            // One for a simulation, because then everything happens in the same order each time.
            threads: Some(if time.is_simulated() { 1 } else { THREADS }),
            time,
            tx,
            thread: thread.expect("failed to start the hub's thread"),
        }
    }

    pub(super) fn time(&self) -> &Time {
        &self.time
    }

    /// Sends a message from `src`, for what isn't a component. It can be of any type.
    ///
    /// Returns whether it was taken, not whether it arrived.
    pub fn send<M: Contents>(&self, src: NodeId, dst: NodeId, message: &M) -> bool {
        let message = Msg { at: self.time.now(), src, origin: None, dst, contents: message.pack() };
        self.tx.send(HubMsg::Message(message)).is_ok()
    }

    /// Calls `deliver` with every message from now on that `node` hears with `hears`, until it returns
    /// `false`. Someone who isn't a component is on node 0.
    pub fn listen(&self, node: NodeId, hears: &impl Nodes, deliver: impl Fn(&Msg) -> bool + Send + 'static) {
        let (hears, deliver) = (hears.subscriptions(), Box::new(deliver));
        self.add(Listener { node, event: None, hears, deliver });
    }

    pub(super) fn add(&self, listener: Listener) {
        self.tell(HubMsg::Listen(listener));
    }

    /// From now on, it's fine if a message is for a node that has stopped.
    pub(super) fn closing(&self) {
        self.tell(HubMsg::Closing);
    }

    /// A place for a component that will `join`.
    pub(super) fn seat(&self, id: NodeId) -> Seat {
        Seat { id, hub: self.tx.clone() }
    }

    /// Runs components on this many threads. Call it before the first `join`.
    pub(super) fn set_threads(&mut self, threads: usize) {
        self.threads = Some(threads);
    }

    /// Starts running a component.
    pub(super) fn join(&mut self, seat: &Seat, component: impl Future<Output = ()> + Send + 'static) {
        if let Some(count) = self.threads.take() {
            let workers = (0..count).map(|thread| self.start_thread(thread)).collect();
            self.tell(HubMsg::Threads(workers));
        }
        self.tell(HubMsg::Join(seat.id, Box::pin(component)));
    }

    fn start_thread(&self, thread: usize) -> Worker {
        let (worker, components) = mpsc::channel();
        let hub = self.tx.clone();
        let run = move || run_components(thread, components, hub);
        let started = thread::Builder::new().name(format!("keel-{thread}")).spawn(run);
        started.expect("failed to start a thread for components");
        worker
    }

    pub(super) fn advance(&self, advance: Advance) {
        self.tell(HubMsg::Advance(advance));
    }

    /// Waits until everything sent so far has been passed on, and what the hub logs about it too.
    pub fn sync(&self) {
        let (reply, done) = mpsc::channel();
        self.tell(HubMsg::Sync(reply));
        let _ = done.recv();
    }

    /// Stops after passing on everything sent so far.
    pub fn stop(self) {
        self.sync();
        self.tell(HubMsg::Stop);
        let _ = self.thread.join();
    }

    fn tell(&self, msg: HubMsg) {
        let _ = self.tx.send(msg);
    }
}

/// What the hub knows about a component.
struct Component {
    /// `None` while a thread has it.
    paused: Option<Paused>,
    /// Whether something may have arrived since it was last sent to a thread.
    has_mail: bool,
    /// Whether it's waiting in `ctx.next()`, which is the only place it may.
    in_next: bool,
    /// When its next timer is due.
    due: Option<Duration>,
    /// When it was last sent to a thread.
    sent: Duration,
    /// Whether everyone was told that it's stuck.
    stuck: bool,
}

impl Component {
    /// Notes that something arrived. Returns whether it's ready to run because of that.
    fn wake(&mut self) -> bool {
        let already_ready = self.has_mail;
        self.has_mail = true;
        self.paused.is_some() && !already_ready
    }
}

/// What the hub's thread keeps.
struct State {
    rx: Receiver<HubMsg>,
    router: Router,
    components: BTreeMap<NodeId, Component>,
    /// Those here that have something to handle, the longest waiting first.
    ready: VecDeque<NodeId>,
    /// When it last looked for stuck ones.
    checked: Duration,
    threads: Vec<Worker>,
    /// Which of those have nothing to run.
    free: Vec<usize>,
    time: Time,
    advance: Advance,
}

impl State {
    fn run(&mut self) {
        loop {
            // Read once, because that's slow on some chips.
            let now = self.time.now();
            self.wake_due(now);
            self.send_to_threads(now);
            self.find_stuck(now);
            match self.rx.recv_timeout(self.sleep_time(now)) {
                Ok(HubMsg::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(msg) => self.handle(msg),
                Err(RecvTimeoutError::Timeout) => self.skip_ahead(),
            }
        }
    }

    fn handle(&mut self, msg: HubMsg) {
        match msg {
            HubMsg::Message(message) => {
                if let Err(problem) = self.router.route(&message) {
                    self.warn(problem);
                }
            }
            HubMsg::Listen(listener) => self.router.listen(listener),
            HubMsg::Follow { id, event, from } => self.router.follow(id, event, from),
            HubMsg::Closing => self.router.close(),
            HubMsg::Threads(threads) => {
                self.free = (0..threads.len()).collect();
                self.threads = threads;
            }
            HubMsg::Join(id, paused) => {
                let new = Component {
                    paused: Some(paused),
                    has_mail: true,
                    in_next: true,
                    due: None,
                    sent: self.time.now(),
                    stuck: false,
                };
                self.components.insert(id, new);
                self.ready.push_back(id);
            }
            HubMsg::Wake(id) => self.wake(id),
            HubMsg::Wait(id, due) => {
                if let Some(component) = self.components.get_mut(&id) {
                    component.in_next = true;
                    component.due = due;
                }
            }
            HubMsg::Back { thread, id, component } => {
                self.take_back(id, component);
                self.free.push(thread);
            }
            HubMsg::Advance(advance) => self.advance = advance,
            HubMsg::Sync(reply) => {
                let _ = reply.send(());
            }
            HubMsg::Stop => {}
        }
    }

    /// Passes on something from the hub itself to everyone.
    fn send(&mut self, message: &impl Contents) {
        let contents = message.pack();
        let message = Msg { at: self.time.now(), src: ALL_NODES, origin: None, dst: ALL_NODES, contents };
        // Only fails for a message to one node.
        let _ = self.router.route(&message);
    }

    fn warn(&mut self, text: String) {
        self.send(&LogPacket { severity: Severity::WARN, message: text });
    }

    /// Tells every component about one of them.
    fn tell_everyone(&mut self, news: &impl Contents) {
        if self.router.is_open() {
            self.send(news);
        }
    }

    fn wake(&mut self, id: NodeId) {
        let Some(component) = self.components.get_mut(&id) else { return };
        if component.wake() {
            self.ready.push_back(id);
        }
    }

    fn wake_due(&mut self, now: Duration) {
        for (id, component) in &mut self.components {
            if component.due.is_some_and(|due| due <= now) {
                component.due = None;
                if component.wake() {
                    self.ready.push_back(*id);
                }
            }
        }
    }

    fn send_to_threads(&mut self, now: Duration) {
        if self.time.is_simulated() && matches!(self.advance, Advance::Hold) {
            return;
        }
        while let Some(thread) = self.free.pop() {
            let Some(id) = self.ready.pop_front() else {
                self.free.push(thread);
                return;
            };
            let Some(component) = self.components.get_mut(&id) else { continue };
            component.sent = now;
            component.has_mail = false;
            component.in_next = false;
            if let Some(paused) = component.paused.take() {
                let _ = self.threads[thread].send((id, paused));
            }
        }
    }

    /// Looks for components that a thread has had for too long, but only now and then, because going
    /// through them all each time would slow down every message. Not in a simulation, where it doesn't
    /// matter how long anything takes.
    fn find_stuck(&mut self, now: Duration) {
        if self.time.is_simulated() || self.until_check(now) > Duration::ZERO {
            return;
        }
        self.checked = now;
        let mut found = Vec::new();
        for (id, component) in &mut self.components {
            let is_away = component.paused.is_none();
            let away_for = self.time.real(now.saturating_sub(component.sent));
            if is_away && !component.stuck && away_for >= STUCK_AFTER {
                component.stuck = true;
                found.push(*id);
            }
        }
        for id in found {
            self.tell_everyone(&InstanceStuck { id });
        }
    }

    /// How long until it looks for stuck components again.
    fn until_check(&self, now: Duration) -> Duration {
        STUCK_AFTER.saturating_sub(self.time.real(now.saturating_sub(self.checked)))
    }

    fn take_back(&mut self, id: NodeId, paused: Option<Paused>) {
        let Some(component) = self.components.get_mut(&id) else { return };
        let finished = paused.is_none();
        if finished || !component.in_next {
            if !finished {
                // Nothing would ever wake it.
                self.warn("Stopped a component: it can only await `ctx.next()`".to_string());
            }
            self.components.remove(&id);
            self.router.leave(id);
            return self.tell_everyone(&InstanceStopped { id });
        }
        component.paused = paused;
        if component.has_mail {
            self.ready.push_back(id);
        }
        if mem::take(&mut component.stuck) {
            self.tell_everyone(&InstanceRecovered { id });
        }
    }

    /// How long the hub can sleep if nothing arrives.
    fn sleep_time(&self, now: Duration) -> Duration {
        if self.time.is_simulated() {
            let can_skip = self.next_skip().is_some();
            return if can_skip { Duration::ZERO } else { Duration::MAX };
        }
        let due = self.next_due().map(|due| self.time.real(due.saturating_sub(now)));
        // While every component is here, none can be stuck.
        let check = (!self.all_waiting()).then(|| self.until_check(now));
        due.into_iter().chain(check).min().unwrap_or(Duration::MAX)
    }

    fn next_due(&self) -> Option<Duration> {
        self.components.values().filter_map(|component| component.due).min()
    }

    /// Whether every component is here with nothing to handle.
    fn all_waiting(&self) -> bool {
        self.ready.is_empty() && self.free.len() == self.threads.len()
    }

    /// The time that a simulation skips to next. `None` if it can't now, or this isn't one.
    fn next_skip(&self) -> Option<Duration> {
        if !self.time.is_simulated() || !self.all_waiting() {
            return None;
        }
        match &self.advance {
            Advance::Until(end, _) => Some(self.next_due().map_or(*end, |due| due.min(*end))),
            Advance::Freely => self.next_due(),
            Advance::Hold | Advance::Frozen => None,
        }
    }

    /// Moves a simulation's clock, if everyone is waiting.
    fn skip_ahead(&mut self) {
        let Some(next) = self.next_skip() else { return };
        self.time.set(next);

        // Those due at the very end still get to run first.
        let more_due = self.next_due().is_some_and(|due| due <= next);
        if let Advance::Until(end, done) = &self.advance {
            if next == *end && !more_due {
                let _ = done.send(());
                self.advance = Advance::Hold;
            }
        }
    }
}

/// What each thread does.
fn run_components(thread: usize, components: Receiver<(NodeId, Paused)>, hub: Sender<HubMsg>) {
    for (id, mut component) in components {
        let mut context = task::Context::from_waker(Waker::noop());
        let run = AssertUnwindSafe(|| component.as_mut().poll(&mut context).is_pending());
        // One that panics is finished, and doesn't take the others with it.
        let waiting = panic::catch_unwind(run).unwrap_or(false);
        let component = waiting.then_some(component);
        if hub.send(HubMsg::Back { thread, id, component }).is_err() {
            return;
        }
    }
}
