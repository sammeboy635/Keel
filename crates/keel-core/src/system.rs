//! Components and the named instances that run them.
//!
//! A component type declares what it can do (`params!`, `telemetry!`, `commands!`, `events!`) and never
//! names itself. `System::spawn` gives each instance its name, node ID, thread, and channel,
//! and connects it to the bus, the log, and the instances that reach others.

use std::any::TypeId;
use std::cell::RefCell;
use std::future::Future;
use std::io;
use std::pin::pin;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::task::{self, Waker};
use std::thread::{self, JoinHandle};

use super::bus::{Bus, NodeId, Port, ALL_NODES};
use super::channel::Deliver;
use super::clock::{Clock, Micros};
use super::entry::Severity;
use super::events::{Events, FromNode, Subscriptions};
use super::handle::Handle;
use super::inbox::{Address, Inbox, Mail, NodeParam};
use super::log::{Emitter, Log};
use super::params::ParamTable;
use super::sequence::Sequence;
use super::timer::{Timer, Timers};
use super::tlm::{Tlm, TlmTable};
use super::when::When;

/// One kind of component. Implement it, then start any number of instances with `System::spawn`.
pub trait Component: Sized + Send + 'static {
    /// What it reacts to, declared with `events!`.
    type Event: Events;
    /// `()` for none.
    type Params: ParamTable + Default + Clone + 'static;
    /// `()` for none.
    type Tlm: TlmTable;

    /// Runs on its own thread. Return when `rx` ends; anything after the loop is cleanup.
    ///
    /// Write it as `async fn run(self, mut rx: Inbox<Self>, ctx: Context<Self>)`, and await nothing but
    /// `rx.next()`.
    fn run(self, rx: Inbox<Self>, ctx: Context<Self>) -> impl Future<Output = ()>;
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
    own: Address<C::Event>,
    timers: Rc<Timers<C::Event>>,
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

    /// Creates an idle timer that gives this component `event()` when it fires.
    /// Keep the returned `Timer`: dropping it cancels it.
    pub fn timer(&self, event: impl Fn() -> C::Event + 'static) -> Timer {
        self.timers.add(move |_| Some(event()))
    }

    /// Creates an idle `Sequence`, which gives this component the events of a `timetable!`,
    /// each at its time. Keep the returned `Sequence`: dropping it cancels it.
    pub fn sequence(&self) -> Sequence<C::Event> {
        Sequence::new(&self.timers)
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
    /// Hears what the others log or that their params are set, so it stops after them.
    outlasts: bool,
    handle: Box<dyn Fn() -> Handle>,
    quit: Box<dyn Fn()>,
    thread: JoinHandle<()>,
}

/// A running program: its instances, and the bus, log, and clock they share.
///
/// Spawn the instances, `wait`, then `shutdown`.
pub struct System {
    log: Log,
    bus: Bus,
    instances: Vec<Instance>,
    /// Those that list `Instance` in their events.
    reaching: Vec<Deliver<Handle>>,
    quit: Sender<()>,
    quits: Receiver<()>,
}

impl System {
    /// All timers and timestamps run on `clock`: `Clock::os()`, or your own.
    pub fn new(clock: Clock) -> Self {
        let log = Log::spawn(clock);
        let (quit, quits) = mpsc::channel();
        Self {
            bus: Bus::spawn(log.emitter(BUS, ALL_NODES)),
            log,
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
    /// or an event arrives according to another component's params or fields: these are wiring mistakes, so
    /// they fail at startup.
    #[track_caller]
    pub fn spawn<C: Component>(
        &mut self,
        name: &'static str,
        id: NodeId,
        component: C,
    ) -> Address<C::Event> {
        self.check_wiring(name, id);
        let events = Subscriptions::<C::Event>::new();
        check_params::<C>(name, &events.timed);
        let outlasts = events.hears_params || !events.from_log.is_empty();

        let (tx, rx) = mpsc::channel();
        let address = Address { id, tx };
        if !events.from_log.is_empty() {
            self.log.listen(address.listener(events.from_log));
        }
        self.introduce(name, &address, events.instance);
        self.bus.attach(id, address.listener(events.from_bus));
        let nodes = self.attach_nodes(name, &address, events.from_node, &component);

        let log = self.log.emitter(name, id);
        let setup = Setup::<C> {
            name,
            rx,
            own: address.clone(),
            bus: self.bus.port(log.clone()),
            tlm: Tlm::new(log.clone()),
            log,
            timed: events.timed,
            nodes,
            quit: self.quit.clone(),
        };
        let run = move || {
            let (inbox, ctx) = setup.finish();
            run_to_end(component.run(inbox, ctx));
        };
        let thread = thread::Builder::new().name(name.to_string()).spawn(run);

        let (own, to) = (address.clone(), address.clone());
        self.instances.push(Instance {
            name,
            id,
            outlasts,
            handle: Box::new(move || own.handle(name)),
            quit: Box::new(move || {
                let _ = to.tx.send(Mail::Quit);
            }),
            thread: thread.expect("failed to start component thread"),
        });
        address
    }

    /// Tells those that listed `Instance` about the new one. If it did too, `event` is what makes that
    /// event, and it's told about all the others, now and later.
    fn introduce<E: Events>(
        &mut self,
        name: &'static str,
        address: &Address<E>,
        event: Option<fn(Handle) -> E>,
    ) {
        self.reaching.retain(|deliver| deliver(address.handle(name)));

        let Some(event) = event else { return };
        let to = address.clone();
        let deliver: Deliver<Handle> = Box::new(move |handle| to.send(event(handle)));
        for other in &self.instances {
            deliver((other.handle)());
        }
        self.reaching.push(deliver);
    }

    /// Connects the events that only want to hear from one node. Returns those whose node is a param,
    /// because it can change.
    #[track_caller]
    fn attach_nodes<C: Component>(
        &self,
        name: &'static str,
        address: &Address<C::Event>,
        from_node: Vec<FromNode<C::Event>>,
        component: &C,
    ) -> Vec<NodeParam> {
        let params = C::Params::default();
        let mut in_params = Vec::new();
        for (event, FromNode { node, event: make }) in from_node.into_iter().enumerate() {
            let param = node(&params);
            let Some(now) = param.or_else(|| node(component)) else {
                panic!("an event of {name} depends on another component's params or fields");
            };
            self.bus.attach_from(address.id, name, event, now, address.listener(vec![make]));
            if param.is_some() {
                in_params.push(NodeParam { event, node, now });
            }
        }
        in_params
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

    /// Closes the bus, so that stopping instances don't look like missing nodes, then stops
    /// every instance, then the log so that final lines are still recorded. Instances that hear
    /// the others' log or param changes stop after them, once they've been sent everything. The last one
    /// spawned stops first, so the first one spawned hears the final lines of all of them.
    pub fn shutdown(self) {
        self.bus.close();
        let (last, others) = self.instances.into_iter().partition(|i| i.outlasts);
        stop(others);
        for listener in last.into_iter().rev() {
            self.bus.sync();
            self.log.sync();
            stop(vec![listener]);
        }
        self.bus.stop();
        self.log.stop();
    }
}

/// Panics if a timed event depends on params that aren't the component's own.
#[track_caller]
fn check_params<C: Component>(name: &str, timed: &[(When, fn() -> C::Event)]) {
    let params = C::Params::default();
    for (when, _) in timed {
        let own_params = match when {
            When::Every(period) => period.get(&params).is_some(),
            When::After(_) => true,
            When::On(ty, _) => *ty == TypeId::of::<C::Params>(),
        };
        assert!(own_params, "an event of {name} depends on another component's params");
    }
}

/// What an instance's thread needs to make its inbox and context. They're made there because they
/// share things that can't move between threads.
struct Setup<C: Component> {
    name: &'static str,
    rx: Receiver<Mail<C::Event>>,
    own: Address<C::Event>,
    log: Emitter,
    bus: Port,
    tlm: Tlm<C::Tlm>,
    timed: Vec<(When, fn() -> C::Event)>,
    nodes: Vec<NodeParam>,
    quit: Sender<()>,
}

impl<C: Component> Setup<C> {
    /// Makes them, and starts the timers of the events listed with `every` and `after`.
    fn finish(self) -> (Inbox<C>, Context<C>) {
        let Self { name, rx, own, log, bus, tlm, timed, nodes, quit } = self;
        let params = Rc::new(RefCell::new(C::Params::default()));
        let timers = Rc::new(Timers::new(log.clone()));

        let mut inbox = Inbox::new(rx, params.clone(), timers.clone(), log.clone(), bus.clone());
        for (when, event) in timed {
            inbox.add_timed(when, event);
        }
        for node in nodes {
            inbox.add_node(node);
        }
        inbox.update_watching();

        (inbox, Context { name, log, bus, tlm, params, own, timers, quit })
    }
}

/// Runs a component's `run`. Waiting in `rx.next()` puts the thread to sleep instead of pausing the
/// future, so it's done the first time it's polled.
fn run_to_end(run: impl Future<Output = ()>) {
    let done = pin!(run).poll(&mut task::Context::from_waker(Waker::noop()));
    assert!(done.is_ready(), "a component can only await `rx.next()`");
}

fn stop(instances: Vec<Instance>) {
    instances.iter().for_each(|i| (i.quit)());
    for instance in instances {
        let _ = instance.thread.join();
    }
}
