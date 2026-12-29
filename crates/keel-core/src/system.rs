//! Components and the named instances that run them.
//!
//! A component type declares what it can do (`params!`, `tlm!`, `commands!`, `events!`) and never
//! names itself. `System::spawn` gives each instance its name, node ID, thread, and channel,
//! and connects it to the bus, the log, and the instances that reach others.

use std::any::TypeId;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::bus::{Bus, NodeId, Port, ALL_NODES};
use super::channel::Deliver;
use super::clock::{Clock, Micros};
use super::entry::Severity;
use super::events::{Events, Subscriptions};
use super::handle::{Call, Handle, Host};
use super::log::{Emitter, Log};
use super::messages::Message;
use super::params::ParamTable;
use super::sequence::{Sequence, Sequences};
use super::timer::{Running, Timer, TimerService};
use super::tlm::{Tlm, TlmTable};
use super::when::{Period, When};

/// One kind of component. Implement it, then start any number of instances with `System::spawn`.
pub trait Component: Sized + Send + 'static {
    /// What it reacts to, declared with `events!`.
    type Event: Events;
    /// `()` for none.
    type Params: ParamTable + Default + Clone + 'static;
    /// `()` for none.
    type Tlm: TlmTable;

    /// Runs on its own thread. Return when `rx` ends; anything after the loop is cleanup.
    fn run(self, rx: Inbox<Self>, ctx: Context<Self>);
}

/// What actually travels on an instance's channel.
enum Mail<E> {
    Event(E),
    /// From the timer with this number, and which of its starts.
    Timer(u32, u32, E),
    /// The same, from the timer of a `Sequence`, which holds the event itself.
    Sequence(u32, u32),
    Call(Call),
    Quit,
}

/// Where to reach an instance.
pub struct Address<E> {
    /// For sending it messages with `ctx.bus`.
    pub id: NodeId,
    tx: Sender<Mail<E>>,
}

impl<E> Address<E> {
    /// `false` if the instance has stopped.
    pub fn send(&self, event: E) -> bool {
        self.tx.send(Mail::Event(event)).is_ok()
    }

    /// Passes on what `events` makes of each message. It runs on the pipe's thread, so the component
    /// only wakes for messages it wants.
    fn listener(
        &self,
        events: Vec<fn(&Message) -> Option<E>>,
    ) -> impl Fn(&Message) -> bool + Send + 'static
    where
        E: Send + 'static,
    {
        let to = self.clone();
        move |message| {
            let wanted = events.iter().filter_map(|event| event(message));
            wanted.fold(true, |sent, event| to.send(event) && sent)
        }
    }

    fn handle(&self, name: &'static str) -> Handle
    where
        E: Events,
    {
        let (tx, to) = (self.tx.clone(), self.clone());
        Handle::new(name, self.id, move |call| tx.send(Mail::Call(call)).is_ok())
            .with_commands(move |cmd| to.send(E::command(cmd)))
    }
}

// Not derived, because that would need `E: Clone`.
impl<E> Clone for Address<E> {
    fn clone(&self) -> Self {
        let tx = self.tx.clone();
        Self { id: self.id, tx }
    }
}

/// An instance's events: `for event in rx`. The loop ends when the system shuts down.
///
/// Calls from `Handle`s run on the way, on the component's own thread, so params never
/// change in the middle of handling an event.
pub struct Inbox<C: Component> {
    rx: Receiver<Mail<C::Event>>,
    params: Rc<RefCell<C::Params>>,
    /// Params that were set but the component hasn't been told about yet.
    changed: VecDeque<&'static str>,
    /// For leaving out events of timers that have since been stopped or started again.
    running: Running,
    sequences: Rc<Sequences<C::Event>>,
    /// The events listed with `every`.
    repeating: Vec<Repeating>,
    /// For the events listed with `after`. Kept because dropping a timer cancels it.
    _once: Vec<Timer>,
    /// The events listed with `on`: the params each is for, and what makes it.
    on_params: Vec<(&'static [&'static str], fn() -> C::Event)>,
    /// Makes a `ParamChanged`, if the component listed it.
    param_changed: Option<fn(&'static str) -> C::Event>,
    /// Events for a param that was set, which go before what's in `rx`.
    next: VecDeque<C::Event>,
    log: Emitter,
}

/// An event listed with `every`.
struct Repeating {
    period: Period,
    timer: Timer,
    /// What `period` was when the timer was last started.
    now: Duration,
}

impl<C: Component> Inbox<C> {
    /// Starts the timers whose period isn't what it was, and leaves the others alone.
    fn update_repeating(&mut self) {
        let params = self.params.borrow();
        for repeating in &mut self.repeating {
            // Always known: `System::spawn` checked.
            let period = repeating.period.get(&*params).unwrap_or_default();
            if period != repeating.now {
                repeating.now = period;
                repeating.timer.start(period);
            }
        }
    }

    /// Whether `start` is still the timer's latest.
    fn is_current(&self, timer: u32, start: u32) -> bool {
        self.running.borrow().get(&timer) == Some(&start)
    }
}

impl<C: Component> Iterator for Inbox<C> {
    type Item = C::Event;

    fn next(&mut self) -> Option<C::Event> {
        loop {
            if let Some(event) = self.next.pop_front() {
                return Some(event);
            }
            if let Some(name) = self.changed.pop_front() {
                let listed = self.on_params.iter().filter(|(names, _)| names.contains(&name));
                self.next.extend(listed.map(|(_, event)| event()));
                self.next.extend(self.param_changed.map(|event| event(name)));
                continue;
            }
            match self.rx.recv().ok()? {
                Mail::Event(event) => return Some(event),
                Mail::Timer(timer, start, event) => {
                    if self.is_current(timer, start) {
                        return Some(event);
                    }
                }
                Mail::Sequence(timer, start) => {
                    if self.is_current(timer, start) {
                        if let Some(event) = self.sequences.next(timer) {
                            return Some(event);
                        }
                    }
                }
                Mail::Call(call) => {
                    call(&mut Host {
                        params: &mut *self.params.borrow_mut(),
                        log: &self.log,
                        changed: &mut self.changed,
                    });
                    self.update_repeating();
                }
                Mail::Quit => return None,
            }
        }
    }
}

/// What a running instance gets from the system.
pub struct Context<C: Component> {
    /// The instance's name.
    pub name: &'static str,
    /// Writes log lines.
    pub log: Emitter,
    /// Sends messages to other nodes.
    pub bus: Port,
    /// The instance's telemetry. Read its fields directly; change them with `update`.
    pub tlm: Tlm<C::Tlm>,
    params: Rc<RefCell<C::Params>>,
    /// The instance itself, for timer events.
    own: Address<C::Event>,
    timers: TimerService,
    timer_count: Cell<u32>,
    running: Running,
    sequences: Rc<Sequences<C::Event>>,
    quit: Sender<()>,
}

impl<C: Component> Context<C> {
    /// The time on the system's clock.
    pub fn now_us(&self) -> Micros {
        self.log.now_us()
    }

    /// The current param values.
    pub fn params(&self) -> C::Params {
        self.params.borrow().clone()
    }

    /// The component's own address, for threads it starts.
    pub fn address(&self) -> Address<C::Event> {
        self.own.clone()
    }

    /// Reaches the component itself, as `Instance(Handle)` does the others.
    pub fn handle(&self) -> Handle {
        self.own.handle(self.name)
    }

    /// Asks for the whole program to stop: ends `System::wait`.
    pub fn quit(&self) {
        let _ = self.quit.send(());
    }

    /// Creates an idle timer that puts `event()` in this component's inbox when it fires.
    /// Keep the returned `Timer`: dropping it cancels it.
    pub fn timer(&self, event: impl Fn() -> C::Event + Send + 'static) -> Timer {
        self.new_timer(move |timer, start| Mail::Timer(timer, start, event()))
    }

    /// Creates an idle `Sequence`, which puts the events of a `timetable!` in this component's
    /// inbox, each at its time. Keep the returned `Sequence`: dropping it cancels it.
    pub fn sequence(&self) -> Sequence<C::Event> {
        self.sequences.add(self.new_timer(Mail::Sequence))
    }

    /// `mail` is given the timer's number and which of its starts this is.
    fn new_timer(&self, mail: impl Fn(u32, u32) -> Mail<C::Event> + Send + 'static) -> Timer {
        let id = (self.name, self.timer_count.get());
        self.timer_count.set(id.1 + 1);
        let tx = self.own.tx.clone();
        let fire = move |start| tx.send(mail(id.1, start)).is_ok();
        self.timers.create(id, self.running.clone(), fire)
    }

    /// For devices that send when they want: calls `read` over and over on a thread of its
    /// own, so it can wait, and puts each event it returns in this component's inbox. Keep the
    /// returned `Source`: dropping it ends this.
    ///
    /// An error also ends it: it's logged, and `stopped` is put in the inbox.
    pub fn source(
        &self,
        mut read: impl FnMut() -> io::Result<C::Event> + Send + 'static,
        stopped: C::Event,
    ) -> Source {
        let (own, log) = (self.own.clone(), self.log.clone());
        let (keep, dropped) = mpsc::channel();
        thread::spawn(move || loop {
            let result = read();
            if dropped.try_recv() == Err(TryRecvError::Disconnected) {
                return;
            }
            match result {
                Ok(event) => {
                    own.send(event);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => {
                    log.write(Severity::WARN, format!("Stopped reading: {error}"));
                    own.send(stopped);
                    return;
                }
            }
        });
        Source { _keep: keep }
    }
}

/// A running `Context::source`. Dropping it ends it: nothing more arrives, but its thread stays
/// until the current `read` returns. Shutdown doesn't wait for that.
#[must_use]
pub struct Source {
    _keep: Sender<()>,
}

/// The bus's name in the log.
pub const BUS: &str = "bus";

/// Names already used by the console or the framework, so no instance can have them.
const RESERVED: [&str; 7] = ["param", "tlm", "help", "quit", "exit", "all", BUS];

struct Instance {
    name: &'static str,
    id: NodeId,
    /// Lists `Recorded` or something `from log` in its events.
    records: bool,
    handle: Box<dyn Fn() -> Handle>,
    quit: Box<dyn Fn()>,
    thread: JoinHandle<()>,
}

/// A running program: its instances, and the bus, log, and timers they share.
///
/// Spawn the instances, `wait`, then `shutdown`.
pub struct System {
    log: Log,
    bus: Bus,
    timers: TimerService,
    instances: Vec<Instance>,
    /// Those that list `Instance` in their events.
    reaching: Vec<Deliver<Handle>>,
    quit: Sender<()>,
    quits: Receiver<()>,
}

impl System {
    /// All timers and timestamps run on `clock`: `Clock::os()`, or your own.
    pub fn new(clock: Clock) -> Self {
        let timers = TimerService::spawn(clock);
        let log = Log::spawn(clock);
        let (quit, quits) = mpsc::channel();
        Self {
            bus: Bus::spawn(log.emitter(BUS, ALL_NODES)),
            log,
            timers,
            instances: Vec::new(),
            reaching: Vec::new(),
            quit,
            quits,
        }
    }

    /// Starts `component` as the instance `name` on node `id` and returns its address.
    /// ID 0 makes it a receive-only listener that hears every message.
    ///
    /// Panics if the name or nonzero ID is taken, the name is reserved or isn't `[a-z0-9_]+`,
    /// or an event arrives according to another component's params: these are wiring mistakes, so
    /// they fail at startup.
    #[track_caller]
    pub fn spawn<C: Component>(
        &mut self,
        name: &'static str,
        id: NodeId,
        component: C,
    ) -> Address<C::Event> {
        self.check_wiring(name, id);
        let Subscriptions { timed, from_bus, from_log, param_changed, instance } =
            Subscriptions::<C::Event>::new();
        let params = C::Params::default();
        for (when, _) in &timed {
            let own_params = match when {
                When::Every(period) => period.get(&params).is_some(),
                When::After(_) => true,
                When::On(ty, _) => *ty == TypeId::of::<C::Params>(),
            };
            assert!(own_params, "an event of {name} depends on another component's params");
        }
        let (tx, rx) = mpsc::channel();
        let address = Address { id, tx };

        let records = !from_log.is_empty();
        if records {
            self.log.listen(address.listener(from_log));
        }
        self.reaching
            .retain(|deliver| deliver(address.handle(name)));
        if let Some(event) = instance {
            let to = address.clone();
            let deliver: Deliver<Handle> = Box::new(move |handle| to.send(event(handle)));
            self.instances.iter().for_each(|i| {
                deliver((i.handle)());
            });
            self.reaching.push(deliver);
        }
        self.bus.attach(id, address.listener(from_bus));

        let log = self.log.emitter(name, id);
        let tlm = Tlm::new(log.clone());
        let bus = self.bus.port(log.clone());
        let timers = self.timers.clone();
        let quit = self.quit.clone();
        let own = address.clone();
        let run = move || {
            // Shared by the inbox and the context, which both stay on this thread.
            let params = Rc::new(RefCell::new(C::Params::default()));
            let running = Running::default();
            let sequences = Rc::new(Sequences::new());
            let mut inbox = Inbox {
                rx,
                params: params.clone(),
                changed: VecDeque::new(),
                running: running.clone(),
                sequences: sequences.clone(),
                repeating: Vec::new(),
                _once: Vec::new(),
                on_params: Vec::new(),
                param_changed,
                next: VecDeque::new(),
                log: log.clone(),
            };
            let ctx = Context {
                name,
                log,
                bus,
                tlm,
                params,
                own,
                timers,
                timer_count: Cell::new(0),
                running,
                sequences,
                quit,
            };
            for (when, event) in timed {
                match when {
                    When::Every(period) => {
                        let timer = ctx.timer(event);
                        inbox.repeating.push(Repeating { period, timer, now: Duration::ZERO });
                    }
                    When::After(delay) => {
                        let timer = ctx.timer(event);
                        timer.start_once(delay);
                        inbox._once.push(timer);
                    }
                    When::On(_, names) => inbox.on_params.push((names, event)),
                }
            }
            inbox.update_repeating();
            component.run(inbox, ctx);
        };
        let thread = thread::Builder::new().name(name.to_string()).spawn(run);
        let (own, to) = (address.clone(), address.clone());
        self.instances.push(Instance {
            name,
            id,
            records,
            handle: Box::new(move || own.handle(name)),
            quit: Box::new(move || {
                let _ = to.tx.send(Mail::Quit);
            }),
            thread: thread.expect("failed to start component thread"),
        });
        address
    }

    #[track_caller]
    fn check_wiring(&self, name: &str, id: NodeId) {
        let valid = |b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_');
        assert!(
            !name.is_empty() && name.bytes().all(valid),
            "instance name must be [a-z0-9_]+: {name:?}"
        );
        assert!(
            !RESERVED.contains(&name),
            "instance name is reserved: {name}"
        );
        for other in &self.instances {
            assert!(other.name != name, "duplicate instance name: {name}");
            assert!(
                other.id != id || id == ALL_NODES,
                "duplicate node ID {id}: {} and {name}",
                other.name
            );
        }
    }

    /// Waits until a component calls `Context::quit`.
    pub fn wait(&self) {
        let _ = self.quits.recv();
    }

    /// Stops the bus, so that stopping instances don't look like missing nodes, then
    /// every instance, then the log so that final lines are still recorded. Instances that
    /// record the others stop after them, once they've been sent everything. The last one
    /// spawned stops first, so the first one spawned hears the final lines of all of them.
    pub fn shutdown(self) {
        self.bus.stop();
        let (recorders, others) = self.instances.into_iter().partition(|i| i.records);
        stop(others);
        for recorder in recorders.into_iter().rev() {
            self.log.sync();
            stop(vec![recorder]);
        }
        self.log.stop();
    }
}

fn stop(instances: Vec<Instance>) {
    instances.iter().for_each(|i| (i.quit)());
    for instance in instances {
        let _ = instance.thread.join();
    }
}
