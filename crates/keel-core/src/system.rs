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
use super::bus::{Bus, Hears, NodeId, ALL_NODES};
use super::clock::{Clock, Time};
use super::commands::{CommandMeta, COMMANDS};
use super::context::{Context, NodeParam};
use super::entry::Severity;
use super::error::Rejected;
use super::events::{Events, FromNode, Subscriptions};
use super::handle::Handle;
use super::hub::{Advance, Hub};
use super::messages::{Contents, Msg, To};
use super::params::{ParamSet, ParamTable, Params};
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

/// The bus's name in the log.
pub const BUS: &str = "bus";

/// What the log calls the program itself, when it sends something with `System::send`.
pub const MAIN: &str = "main";

/// Names already used by the console or the framework, so no instance can have them.
const RESERVED: [&str; 8] = ["param", "tlm", "help", "quit", "exit", "all", BUS, MAIN];

struct Instance {
    handle: Handle,
    /// Lists something `from all`, so it stops after the others.
    outlasts: bool,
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
    instances: Vec<Instance>,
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
            main: hub.bus(MAIN, ALL_NODES),
            hub,
            instances: Vec::new(),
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
        let outlasts = !events.from_all.is_empty();

        let (tx, mail) = mpsc::channel();
        let address = Address { id, tx, seat: self.hub.seat() };
        if !events.from_all.is_empty() {
            self.hub.listen(Hears::All, address.listener(events.from_all));
        }
        let from_bus = address.listener(events.from_bus);
        let from_bus = for_node(&address, events.commands, self.hub.bus(name, id), from_bus);
        self.hub.listen(Hears::To(id), from_bus);
        let nodes = self.attach_nodes(name, &address, events.from_node, &component, &params.now);
        // It can be sent messages now, such as its saved params.
        let handle = address.handle(name, params.clone());
        self.introduce(&handle, &address, events.instance);

        let bus = self.hub.bus(name, id);
        let mut ctx = Context::new(name, address.clone(), mail, params, bus, self.quit.clone());
        ctx.listen(events.timed, nodes, &component);
        let run = component.run(ctx);
        let (running, finished) = mpsc::channel();
        self.hub.join(&address.seat, async move {
            // Dropped when `run` returns or panics, which is what `finished` waits for.
            let _running: Sender<()> = running;
            run.await;
        });

        let to = address.clone();
        self.instances.push(Instance {
            handle,
            outlasts,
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

    /// Connects the events that only want to hear from one node. Returns those whose node is a param,
    /// because it can change.
    #[track_caller]
    fn attach_nodes<C: Component>(
        &self,
        name: &'static str,
        address: &Address<C::Event>,
        from_node: Vec<FromNode<C::Event>>,
        component: &C,
        params: &C::Params,
    ) -> Vec<NodeParam> {
        let mut in_params = Vec::new();
        for (event, FromNode { node, event: make }) in from_node.into_iter().enumerate() {
            let param = node(params);
            let Some(now) = param.or_else(|| node(component)) else {
                not_its_own(name);
            };
            let hears = Hears::ToFrom { id: address.id, event, from: now };
            self.hub.listen(hears, address.listener(vec![make]));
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
        assert!(id != ALL_NODES, "{name} can't have node ID 0: sending to 0 reaches everyone");
        for Instance { handle: other, .. } in &self.instances {
            assert!(other.name != name, "duplicate instance name: {name}");
            assert!(other.id != id, "duplicate node ID {id}: {} and {name}", other.name);
        }
    }

    /// Sends an instance a command, as an operator would type it: `system.command("pinger", &["send", "5"])`.
    /// Doesn't wait for the instance to handle it.
    pub fn command(&self, instance: &str, words: &[&str]) -> Result<(), Rejected> {
        let found = self.instances.iter().find(|i| i.handle.name == instance);
        let Some(found) = found else {
            return Err(Rejected(format!("Unknown instance: {instance}")));
        };
        found.handle.command(&self.main, words)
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
        self.hub.listen(Hears::All, move |message| tx.send(message.clone()).is_ok());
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

    /// Stops every instance. From now on only `from all` hears messages, so that stopping instances
    /// don't look like missing nodes, and final lines are still recorded. Instances that list
    /// something `from all` stop after the others, once they've been sent everything. The last one
    /// spawned stops first, so the first one spawned hears the final lines of all of them.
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

/// What an instance does with each message for it. keel itself handles a `ParamSet`; the rest goes to
/// `deliver`. Logs when it's a command that isn't one of `commands`.
fn for_node<E: Send + 'static>(
    address: &Address<E>,
    commands: Vec<CommandMeta>,
    bus: Bus,
    deliver: impl Fn(&Msg) -> bool + Send + 'static,
) -> impl Fn(&Msg) -> bool + Send + 'static {
    let own = address.clone();
    move |message| {
        if let Some(set) = message.decode::<ParamSet>() {
            return own.deliver(Mail::Set(set));
        }
        let is_command = (COMMANDS..COMMANDS + 128).contains(&message.schema.kind);
        let is_known = commands.iter().any(|command| command.schema == message.schema);
        if is_command && !is_known && message.to != To::Node(ALL_NODES) {
            let (name, source) = (message.schema.name, message.source);
            bus.log(Severity::WARN, format!("Not one of my commands: {name} from {source}"));
        }
        deliver(message)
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

fn stop(instances: Vec<Instance>) {
    instances.iter().for_each(|i| (i.quit)());
    for instance in instances {
        let _ = instance.finished.recv();
    }
}
