//! Components and the named instances that run them.
//!
//! A component type declares what it can do (`params!`, `tlm!`, `commands!`, `events!`) and never
//! names itself. `System::spawn` gives each instance its name, node ID, thread, and channel,
//! and connects it to the bus, the log, and the instances that reach others.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};

use super::bus::{Bus, NodeId, Port, ALL_NODES};
use super::channel::Deliver;
use super::clock::{Clock, Micros};
use super::entry::Severity;
use super::events::Events;
use super::handle::{Call, Handle, Host};
use super::log::{Emitter, Log};
use super::params::ParamTable;
use super::sequence::{Sequence, Sequences};
use super::timer::{Running, Timer, TimerService};
use super::tlm::{Tlm, TlmTable};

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
    log: Emitter,
}

impl<C: Component> Inbox<C> {
    /// Whether `start` is still the timer's latest.
    fn is_current(&self, timer: u32, start: u32) -> bool {
        self.running.borrow().get(&timer) == Some(&start)
    }
}

impl<C: Component> Iterator for Inbox<C> {
    type Item = C::Event;

    fn next(&mut self) -> Option<C::Event> {
        loop {
            if let Some(name) = self.changed.pop_front() {
                match C::Event::param_changed(name) {
                    Some(event) => return Some(event),
                    None => continue,
                }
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
    /// Lists `Recorded` in its events.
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
            bus: Bus::spawn(log.emitter(BUS)),
            log,
            timers,
            instances: Vec::new(),
            reaching: Vec::new(),
            quit,
            quits,
        }
    }

    /// Starts `component` as the instance `name` on node `id` and returns its address.
    /// ID 0 makes it a receive-only listener that hears every frame.
    ///
    /// Panics if the name or nonzero ID is taken, or the name is reserved or isn't
    /// `[a-z0-9_]+`: these are wiring mistakes, so they fail at startup.
    #[track_caller]
    pub fn spawn<C: Component>(
        &mut self,
        name: &'static str,
        id: NodeId,
        component: C,
    ) -> Address<C::Event> {
        self.check_wiring(name, id);
        let (tx, rx) = mpsc::channel();
        let address = Address { id, tx };

        if C::Event::RECORDS {
            let to = address.clone();
            self.log
                .listen(move |item| C::Event::recorded(item).is_some_and(|event| to.send(event)));
        }
        self.reaching
            .retain(|deliver| deliver(address.handle(name)));
        if C::Event::REACHES {
            let to = address.clone();
            let deliver: Deliver<Handle> = Box::new(move |instance| {
                C::Event::instance(instance).is_some_and(|event| to.send(event))
            });
            self.instances.iter().for_each(|i| {
                deliver((i.handle)());
            });
            self.reaching.push(deliver);
        }
        let to = address.clone();
        self.bus.attach(id, move |frame| {
            C::Event::message(frame).is_none_or(|event| to.send(event))
        });

        let log = self.log.emitter(name);
        let tlm = Tlm::new(log.clone());
        let bus = self.bus.port(id, log.clone());
        let timers = self.timers.clone();
        let quit = self.quit.clone();
        let own = address.clone();
        let run = move || {
            // Shared by the inbox and the context, which both stay on this thread.
            let params = Rc::new(RefCell::new(C::Params::default()));
            let running = Running::default();
            let sequences = Rc::new(Sequences::new());
            let inbox = Inbox {
                rx,
                params: params.clone(),
                changed: VecDeque::new(),
                running: running.clone(),
                sequences: sequences.clone(),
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
            component.run(inbox, ctx);
        };
        let thread = thread::Builder::new().name(name.to_string()).spawn(run);
        let (own, to) = (address.clone(), address.clone());
        self.instances.push(Instance {
            name,
            id,
            records: C::Event::RECORDS,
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
