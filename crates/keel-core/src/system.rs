//! Components and the named instances that run them.
//!
//! A component type declares what it can do (`params!`, `telemetry!`, `commands!`, `events!`) and never
//! names itself. `System::spawn` gives each instance its name, node ID, and `Context`, and connects it to
//! the hub, which runs it, and to the instances that reach others.

use std::any::TypeId;
use std::future::Future;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use super::address::{Address, Mail};
use super::bus::{subscribe, Bus, Listener, NodeId, Subscription, ALL_NODES};
use super::clock::{Clock, Time};
use super::commands::CommandMeta;
use super::context::{Context, NodeParam};
use super::entry::Severity;
use super::events::{Events, Heard, Subscriptions};
use super::handle::Handle;
use super::hub::{Advance, Hub};
use super::messages::{Contents, Msg};
use super::names::Names;
use super::params::{ParamAsk, ParamSet, ParamTable, Params};
use super::schema::Group;
use super::tlm::TlmTable;
use super::when::When;

/// One kind of component. Implement it, then start any number of instances with `System::spawn`.
pub trait Component: Sized + Send + 'static {
    /// What it reacts to, declared with `events!`.
    type Event: Events;
    /// `()` for none.
    type Params: ParamTable + Default + Clone + Send + Sync + 'static;
    /// `()` for none.
    type Tlm: TlmTable;

    /// Return when `ctx.next()` gives `None`; anything after the loop is cleanup. It can be on another thread after
    /// each event, so everything it keeps has to be `Send`. While it blocks, it keeps its thread from the
    /// others: see `System::threads`.
    ///
    /// Write it as `async fn run(self, mut ctx: Context<Self>)`, and await nothing but `ctx.next()`.
    fn run(self, ctx: Context<Self>) -> impl Future<Output = ()> + Send + 'static;

    /// Gives this instance its own starting params, where it's spawned. The others start as the
    /// defaults in `params!`:
    ///
    /// ```ignore
    /// system.spawn("imu_port", IMU_PORT, Serial { to: IMU }.with(|params| params.baud = 921_600));
    /// ```
    ///
    /// A param that's reset goes back to this.
    fn with(self, set: impl FnOnce(&mut Self::Params)) -> With<Self> {
        let mut params = Self::Params::default();
        set(&mut params);
        With { component: self, params }
    }
}

/// A component and what its params start as. Made by [`Component::with`].
pub struct With<C: Component> {
    component: C,
    params: C::Params,
}

/// What `System::spawn` takes: a component, or one with its own starting params.
pub trait Spawn {
    /// The component itself.
    type Component: Component;

    /// The component, and what its params start as.
    fn parts(self) -> (Self::Component, <Self::Component as Component>::Params);
}

impl<C: Component> Spawn for C {
    type Component = C;

    fn parts(self) -> (C, C::Params) {
        (self, C::Params::default())
    }
}

impl<C: Component> Spawn for With<C> {
    type Component = C;

    fn parts(self) -> (C, C::Params) {
        (self.component, self.params)
    }
}

/// What the log calls keel itself, and `main` when it sends something with `System::send`. Both are on
/// node 0.
pub const KEEL: &str = "keel";

/// Names already used by the console or the framework, so no instance can have them.
const RESERVED: [&str; 8] = ["param", "tlm", "help", "quit", "exit", "restart", "all", KEEL];

/// What it takes to stop an instance.
struct Spawned {
    handle: Handle,
    /// Lists something `from all`, or has a `subscribe::<Msg>()`, so it stops after the others.
    outlasts: bool,
    /// Gives it everyone's names.
    name: Box<dyn Fn(Names)>,
    quit: Box<dyn Fn()>,
    /// Ends when it has finished.
    finished: Receiver<()>,
}

/// A running program: its instances, and the hub that runs and connects them.
///
/// Spawn the instances, `wait`, then `shutdown`.
pub struct System {
    hub: Hub,
    /// For what the program itself sends.
    main: Bus,
    instances: Vec<Spawned>,
    names: Names,
    /// Those that list `Instance` in their events.
    reaching: Vec<Box<dyn Fn(Handle) -> bool + Send>>,
    quit: Sender<()>,
    quits: Receiver<()>,
}

impl System {
    /// All timers and timestamps run on `clock`: `Clock::os()`, or your own.
    pub fn new(clock: Clock) -> Self {
        Self::on(Time::Real(clock))
    }

    /// Runs as fast as it can, with a clock that starts at 0 and skips to the next timer whenever
    /// nobody has anything left to do. No timer is ever late, and everything happens in the same order
    /// each time, unless a component uses a `Source`, a thread of its own, or real time.
    ///
    /// Nothing runs until `run_for` or `wait`.
    pub fn simulated() -> Self {
        Self::on(Time::Simulated(Arc::default()))
    }

    /// Runs the components on this many threads instead of two. The hub has one of its own besides.
    ///
    /// Each component that blocks keeps one from the others, so there should be more threads than
    /// components that block at the same time.
    ///
    /// Panics after the first `spawn`, for zero threads, and for a simulation, which always has one.
    #[track_caller]
    pub fn threads(mut self, threads: usize) -> Self {
        assert!(self.instances.is_empty(), "set the number of threads before the first `spawn`");
        assert!(threads > 0, "components need at least one thread");
        assert!(!self.hub.time().is_simulated(), "a simulated system always has one thread");
        self.hub.set_threads(threads);
        self
    }

    fn on(time: Time) -> Self {
        let (quit, quits) = mpsc::channel();
        let hub = Hub::start(time);
        Self {
            main: hub.bus(ALL_NODES),
            hub,
            instances: Vec::new(),
            names: Names::default(),
            reaching: Vec::new(),
            quit,
            quits,
        }
    }

    /// Starts `component` as the instance `name` on node `id` and returns its address.
    ///
    /// Panics if the name or ID is taken, the ID is 0, the name is reserved or isn't `[a-z0-9_]+`,
    /// an event arrives according to another component's params or fields, or a param starts as
    /// something that it can't be set to: these are wiring mistakes, so they fail at startup.
    #[track_caller]
    pub fn spawn<S: Spawn>(
        &mut self,
        name: &'static str,
        id: NodeId,
        component: S,
    ) -> Address<<S::Component as Component>::Event> {
        let (component, params) = component.parts();
        self.start(name, id, component, params)
    }

    #[track_caller]
    fn start<C: Component>(
        &mut self,
        name: &'static str,
        id: NodeId,
        component: C,
        params: C::Params,
    ) -> Address<C::Event> {
        self.check_wiring(name, id);
        let params = match Params::new(params) {
            Ok(params) => params,
            Err(problem) => panic!("wrong starting param for {name}: {problem}"),
        };
        let events = Subscriptions::<C::Event>::new();
        check_timed(name, &events.timed, &component);
        let is_from_all = |heard: &Heard<C::Event>| {
            let subscriptions = (heard.nodes)(&component).unwrap_or_default();
            subscriptions.iter().any(Subscription::is_from_all)
        };
        let outlasts = events.heard.iter().any(is_from_all);

        // First, so that everyone has its name before anything that it sends.
        self.names = self.names.with(id, name);
        self.instances.iter().for_each(|other| (other.name)(self.names.clone()));

        let commands: Arc<[CommandMeta]> = events.commands.into();
        let (tx, mail) = mpsc::channel();
        let address = Address { id, tx, seat: self.hub.seat(id) };
        let bus = self.hub.bus(id);
        self.hub.listen(id, &ALL_NODES, for_keel(&address, commands.clone(), bus.clone()));
        let nodes = self.attach(name, &address, events.heard, &component, &params.now);
        // It can be sent messages now, such as its saved params.
        let handle = Handle::new(name, id, commands, &params);
        self.introduce(&handle, &address, events.instance);

        let (own, quit) = (address.clone(), self.quit.clone());
        let mut ctx = Context::new(own, handle.clone(), mail, params, bus, self.names.clone(), quit);
        ctx.listen(events.timed, nodes, &component);
        // In a box, or the `async` below would set aside room for it twice.
        let run = Box::pin(component.run(ctx));
        let (running, finished) = mpsc::channel();
        self.hub.join(&address.seat, async move {
            // Dropped when `run` returns or panics, which is what `finished` waits for.
            let _running: Sender<()> = running;
            run.await;
        });

        let (to, named) = (address.clone(), address.clone());
        self.instances.push(Spawned {
            handle,
            outlasts,
            name: Box::new(move |names| {
                named.deliver(Mail::Names(Box::new(names)));
            }),
            quit: Box::new(move || {
                to.deliver(Mail::Quit);
            }),
            finished,
        });
        address
    }

    /// Tells those that listed `Instance` about the new one. If it did too, `event` is what makes that
    /// event, and it's told about all the others, now and later.
    fn introduce<E: Events>(
        &mut self,
        new: &Handle,
        address: &Address<E>,
        event: Option<fn(Handle) -> E>,
    ) {
        self.reaching.retain(|deliver| deliver(new.clone()));

        let Some(event) = event else { return };
        let to = address.clone();
        let deliver = move |handle| to.send(event(handle));
        for other in &self.instances {
            deliver(other.handle.clone());
        }
        self.reaching.push(Box::new(deliver));
    }

    /// Connects the events that come from messages. Returns those whose nodes are a param, because it can
    /// change.
    #[track_caller]
    fn attach<C: Component>(
        &self,
        name: &'static str,
        address: &Address<C::Event>,
        heard: Vec<Heard<C::Event>>,
        component: &C,
        params: &C::Params,
    ) -> Vec<NodeParam> {
        let mut in_params = Vec::new();
        for (event, Heard { nodes, event: read }) in heard.into_iter().enumerate() {
            let fixed = nodes(component);
            let is_param = fixed.is_none();
            let Some(now) = fixed.or_else(|| nodes(params)) else {
                not_its_own(name);
            };
            self.hub.add(Listener {
                node: address.id,
                event: Some(event),
                hears: now.clone(),
                deliver: Box::new(address.listener(read)),
            });
            if is_param {
                in_params.push(NodeParam { event, nodes, now });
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
        assert!(id != ALL_NODES, "{name} can't have node ID 0: sending to 0 reaches everyone");
        for Spawned { handle: other, .. } in &self.instances {
            assert!(other.name != name, "duplicate instance name: {name}");
            assert!(other.id != id, "duplicate node ID {id}: {} and {name}", other.name);
        }
    }

    /// Sends a message or a command to one node, or to all of them with `ALL_NODES`, from the program
    /// itself: `system.send(PINGER, PingerCmd::Start)`. A component uses `send!`.
    ///
    /// It's from node 0, so an answer to its `src` would go to everyone.
    pub fn send<M: Contents>(&self, dst: NodeId, message: M) -> bool {
        self.main.send(dst, &message)
    }

    /// Everything that anyone sends from now on, as `from all` gives it to a component. After `run_for`,
    /// `try_iter` gives all that was sent until then.
    ///
    /// Messages are kept until they're read. Dropping the `Receiver` ends this.
    pub fn tap(&self) -> Receiver<Msg> {
        let (tx, messages) = mpsc::channel();
        self.hub.listen(ALL_NODES, &subscribe::<Msg>(), move |message| tx.send(message.clone()).is_ok());
        messages
    }

    /// Waits until a component calls `Context::quit`.
    pub fn wait(&self) {
        self.hub.advance(Advance::Freely);
        let _ = self.quits.recv();
    }

    /// Runs a `System::simulated` for this long, and returns once everything until then is done.
    /// Between calls nothing happens, so what's sent then arrives in the same order each time.
    pub fn run_for(&self, time: Duration) {
        assert!(self.hub.time().is_simulated(), "only a simulated system can `run_for`");
        let (reply, done) = mpsc::channel();
        self.hub.advance(Advance::Until(self.hub.time().now() + time, reply));
        let _ = done.recv();
    }

    /// Stops every instance. From now on, one that has stopped doesn't look like a missing node. Instances
    /// that list something `from all` stop after the others, once they've been sent everything. The last
    /// one spawned stops first, so the first one spawned hears the final lines of all of them.
    pub fn shutdown(self) {
        self.hub.close_bus();
        self.hub.advance(Advance::Frozen);
        // So that what was sent before this still arrives first.
        self.hub.sync();
        let (last, others) = self.instances.into_iter().partition(|i| i.outlasts);
        stop(others);
        for listener in last.into_iter().rev() {
            self.hub.sync();
            stop(vec![listener]);
        }
        self.hub.stop();
    }
}

/// What keel does with each message for an instance: handles a `ParamSet` and a `ParamAsk`, and logs when
/// it's a command that isn't one of `commands`. The rest is up to its events.
fn for_keel<E: Send + 'static>(
    address: &Address<E>,
    commands: Arc<[CommandMeta]>,
    bus: Bus,
) -> impl Fn(&Msg) -> bool + Send + 'static {
    let own = address.clone();
    move |message| {
        if let Some(set) = message.decode::<ParamSet>() {
            return own.deliver(Mail::Set(Box::new(set)));
        }
        if message.decode::<ParamAsk>().is_some() {
            return own.deliver(Mail::Ask(message.src));
        }
        let is_command = message.schema.group == Group::Command;
        let is_known = commands.iter().any(|command| command.schema == message.schema);
        if is_command && !is_known && message.dst != ALL_NODES {
            let (name, sender) = (message.schema.name, message.src);
            bus.log(Severity::WARN, format!("Not one of my commands: {name} from node {sender}"));
        }
        true
    }
}

/// Panics if a timed event depends on params or fields that aren't the component's own.
#[track_caller]
fn check_timed<C: Component>(name: &str, timed: &[(When, fn() -> C::Event)], component: &C) {
    let params = C::Params::default();
    for (when, _) in timed {
        let own = match when {
            When::Every(period) => period.get(&params).or_else(|| period.get(component)).is_some(),
            When::After(_) => true,
            When::On(ty, _) => *ty == TypeId::of::<C::Params>(),
        };
        if !own {
            not_its_own(name);
        }
    }
}

#[track_caller]
fn not_its_own(name: &str) -> ! {
    panic!("an event of {name} depends on another component's params or fields");
}

fn stop(instances: Vec<Spawned>) {
    instances.iter().for_each(|i| (i.quit)());
    for instance in instances {
        let _ = instance.finished.recv();
    }
}
