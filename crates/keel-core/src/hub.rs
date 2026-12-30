//! Runs every component on a fixed number of threads, by sending the component itself to a thread.
//!
//! The hub's own thread holds the components that are waiting. When something arrives for one, or its
//! timer is due, the hub sends it to a free thread. That runs it until it waits in `ctx.next()` with
//! nothing left to handle, and sends it back. So a component is only ever in one place, with everything
//! it owns, and never needs a lock.
//!
//! Everything that components send goes through the hub too. It therefore knows when nobody has
//! anything left to do, which is when a simulation can skip to the next timer.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::panic::{self, AssertUnwindSafe};
use std::pin::Pin;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::task::{self, Waker};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::bus::{Attached, Following, NodeId, Router, ALL_NODES};
use super::channel::Listener;
use super::clock::{Clock, Time};
use super::entry::Severity;
use super::log::Emitter;
use super::messages::Message;
use super::system::BUS;

/// How many threads run components, unless `System::threads` says otherwise.
const THREADS: usize = 2;

/// A component's `run`, stopped at the event it's waiting for.
type Paused = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Hands a thread a component to run, and its number. Dropping this ends the thread.
type Worker = Sender<(usize, Paused)>;

/// Everything that the hub's thread reacts to.
pub(super) enum HubMsg {
    /// What a component sent, to a node or only to be recorded.
    Message(Message),
    /// A node that hears what's sent to it.
    Attach(Attached),
    /// One of a node's events hears from another sender now.
    Follow(Following),
    /// Someone who hears everything.
    Listen(Listener),
    /// From now on, messages between nodes are only recorded.
    CloseBus,
    /// The threads that run components.
    Threads(Vec<Worker>),
    /// A new component, and its number.
    Join(usize, Paused),
    /// Something arrived for this component.
    Wake(usize),
    /// This component is about to wait, until this time if it has a timer.
    Wait(usize, Option<Duration>),
    /// A thread is free again. It sends the component back unless that has finished.
    Back { thread: usize, number: usize, component: Option<Paused> },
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
    number: usize,
    hub: Sender<HubMsg>,
}

impl Seat {
    /// Has the component run, because something arrived for it.
    pub fn wake(&self) {
        let _ = self.hub.send(HubMsg::Wake(self.number));
    }

    /// Says that the component is about to wait, and when its next timer is due.
    pub fn wait(&self, due: Option<Duration>) {
        let _ = self.hub.send(HubMsg::Wait(self.number, due));
    }
}

/// Owns the hub's thread.
pub struct Hub {
    time: Time,
    tx: Sender<HubMsg>,
    thread: JoinHandle<()>,
    seats: usize,
    /// How many threads to start for the first component. `None` once they have been.
    threads: Option<usize>,
}

impl Hub {
    /// A hub without components, for only its log and bus.
    pub fn new(clock: Clock) -> Self {
        Self::start(Time::Real(clock))
    }

    pub(super) fn start(time: Time) -> Self {
        let (tx, rx) = mpsc::channel();
        let mut state = State {
            rx,
            router: Router::new(),
            log: Emitter::new(BUS, ALL_NODES, time.clone(), tx.clone()),
            components: BTreeMap::new(),
            ready: VecDeque::new(),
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
            seats: 0,
        }
    }

    pub(super) fn time(&self) -> &Time {
        &self.time
    }

    /// For the instance `source`, on node `node`, to send with.
    pub fn emitter(&self, source: &'static str, node: NodeId) -> Emitter {
        Emitter::new(source, node, self.time.clone(), self.tx.clone())
    }

    /// Calls `deliver` with everything that anyone sends from now on, until it returns `false`.
    pub fn listen(&self, deliver: impl Fn(&Message) -> bool + Send + 'static) {
        self.send(HubMsg::Listen(Box::new(deliver)));
    }

    /// Calls `deliver` with every message that node `id` should hear.
    pub fn attach(&self, id: NodeId, deliver: impl Fn(&Message) -> bool + Send + 'static) {
        self.send(HubMsg::Attach(Attached { id, from: None, deliver: Box::new(deliver) }));
    }

    /// The same, but only for messages from the node that `from` says, which `Port::follow` changes.
    pub(super) fn attach_from(
        &self,
        id: NodeId,
        from: Following,
        deliver: impl Fn(&Message) -> bool + Send + 'static,
    ) {
        self.send(HubMsg::Attach(Attached { id, from: Some(from), deliver: Box::new(deliver) }));
    }

    /// Drops messages between nodes from now on, after passing on those sent so far. Param changes
    /// still get through.
    pub(super) fn close_bus(&self) {
        self.send(HubMsg::CloseBus);
    }

    /// A place for a component that will `join`.
    pub(super) fn seat(&mut self) -> Seat {
        self.seats += 1;
        Seat { number: self.seats, hub: self.tx.clone() }
    }

    /// Runs components on this many threads. Call it before the first `join`.
    pub(super) fn set_threads(&mut self, threads: usize) {
        self.threads = Some(threads);
    }

    /// Starts running a component.
    pub(super) fn join(&mut self, seat: &Seat, component: impl Future<Output = ()> + Send + 'static) {
        if let Some(count) = self.threads.take() {
            let workers = (0..count).map(|thread| self.start_thread(thread)).collect();
            self.send(HubMsg::Threads(workers));
        }
        self.send(HubMsg::Join(seat.number, Box::pin(component)));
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
        self.send(HubMsg::Advance(advance));
    }

    /// Waits until everything sent so far has been passed on, and what the hub logs about it too.
    pub fn sync(&self) {
        for _ in 0..2 {
            let (reply, done) = mpsc::channel();
            self.send(HubMsg::Sync(reply));
            let _ = done.recv();
        }
    }

    /// Stops after passing on everything sent so far.
    pub fn stop(self) {
        self.sync();
        self.send(HubMsg::Stop);
        let _ = self.thread.join();
    }

    fn send(&self, msg: HubMsg) {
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
    /// For what the hub itself has to say.
    log: Emitter,
    components: BTreeMap<usize, Component>,
    /// Those here that have something to handle, the longest waiting first.
    ready: VecDeque<usize>,
    threads: Vec<Worker>,
    /// Which of those have nothing to run.
    free: Vec<usize>,
    time: Time,
    advance: Advance,
}

impl State {
    fn run(&mut self) {
        loop {
            self.wake_due();
            self.send_to_threads();
            match self.rx.recv_timeout(self.sleep_time()) {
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
                    self.log.write(Severity::WARN, problem);
                }
            }
            HubMsg::Attach(node) => self.router.attach(node),
            HubMsg::Follow(following) => self.router.follow(following),
            HubMsg::Listen(listener) => self.router.listen(listener),
            HubMsg::CloseBus => self.router.close(),
            HubMsg::Threads(threads) => {
                self.free = (0..threads.len()).collect();
                self.threads = threads;
            }
            HubMsg::Join(number, paused) => {
                let new = Component { paused: Some(paused), has_mail: true, in_next: true, due: None };
                self.components.insert(number, new);
                self.ready.push_back(number);
            }
            HubMsg::Wake(number) => self.wake(number),
            HubMsg::Wait(number, due) => {
                if let Some(component) = self.components.get_mut(&number) {
                    component.in_next = true;
                    component.due = due;
                }
            }
            HubMsg::Back { thread, number, component } => {
                self.take_back(number, component);
                self.free.push(thread);
            }
            HubMsg::Advance(advance) => self.advance = advance,
            HubMsg::Sync(reply) => {
                let _ = reply.send(());
            }
            HubMsg::Stop => {}
        }
    }

    fn wake(&mut self, number: usize) {
        let Some(component) = self.components.get_mut(&number) else { return };
        if component.wake() {
            self.ready.push_back(number);
        }
    }

    fn wake_due(&mut self) {
        let now = self.time.now();
        for (number, component) in &mut self.components {
            if component.due.is_some_and(|due| due <= now) {
                component.due = None;
                if component.wake() {
                    self.ready.push_back(*number);
                }
            }
        }
    }

    fn send_to_threads(&mut self) {
        if self.time.is_simulated() && matches!(self.advance, Advance::Hold) {
            return;
        }
        while let Some(thread) = self.free.pop() {
            let Some(number) = self.ready.pop_front() else {
                self.free.push(thread);
                return;
            };
            let Some(component) = self.components.get_mut(&number) else { continue };
            component.has_mail = false;
            component.in_next = false;
            if let Some(paused) = component.paused.take() {
                let _ = self.threads[thread].send((number, paused));
            }
        }
    }

    fn take_back(&mut self, number: usize, paused: Option<Paused>) {
        let Some(component) = self.components.get_mut(&number) else { return };
        if paused.is_none() {
            self.components.remove(&number);
        } else if !component.in_next {
            // Nothing would ever wake it.
            self.log.write(Severity::WARN, "Stopped a component: it can only await `ctx.next()`");
            self.components.remove(&number);
        } else {
            component.paused = paused;
            if component.has_mail {
                self.ready.push_back(number);
            }
        }
    }

    /// How long the hub can sleep if nothing arrives.
    fn sleep_time(&self) -> Duration {
        if self.time.is_simulated() {
            let can_skip = self.next_skip().is_some();
            return if can_skip { Duration::ZERO } else { Duration::MAX };
        }
        match self.next_due() {
            Some(due) => self.time.real(due.saturating_sub(self.time.now())),
            None => Duration::MAX,
        }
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
fn run_components(thread: usize, components: Receiver<(usize, Paused)>, hub: Sender<HubMsg>) {
    for (number, mut component) in components {
        let mut context = task::Context::from_waker(Waker::noop());
        let run = AssertUnwindSafe(|| component.as_mut().poll(&mut context).is_pending());
        // One that panics is finished, and doesn't take the others with it.
        let waiting = panic::catch_unwind(run).unwrap_or(false);
        let component = waiting.then_some(component);
        if hub.send(HubMsg::Back { thread, number, component }).is_err() {
            return;
        }
    }
}
