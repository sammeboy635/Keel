//! Everything a running component has: what arrives for it, its params, telemetry, and timers.

use std::borrow::Cow;
use std::collections::VecDeque;
use std::future::poll_fn;
use std::io;
use std::mem;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::task::Poll;
use std::thread;
use std::time::{Duration, Instant};

use super::address::{Address, Mail};
use super::bus::{Bus, NodeId, Subscription, ALL_NODES};
use super::entry::{log, Severity};
use super::events::NodesGetter;
use super::handle::Handle;
use super::messages::{Contents, Msg};
use super::names::Names;
use super::params::{ParamChange, ParamInfo, ParamSet, ParamTable, Params};
use super::sequence::{Sequence, Timetable};
use super::system::Component;
use super::timer::{Timer, Timers};
use super::tlm::Tlm;
use super::when::{Period, When};

/// How long a component keeps its thread while there's more for it. Then the others in line get a turn.
/// Shorter is fairer, but each turn costs a few microseconds.
const TURN: Duration = Duration::from_millis(1);

/// What a running instance gets from the system. It belongs to the component alone.
///
/// `while let Some(event) = ctx.next().await` gives the component its events.
pub struct Context<C: Component> {
    /// The instance's end of the bus: what `send!` and `log!` use.
    pub bus: Bus,
    /// The instance's telemetry. Read its fields directly; change them with `update`.
    pub tlm: Tlm<C::Tlm>,
    /// What each instance is called. `ctx.name` looks up who sent a message.
    pub names: Names,
    own: Address<C::Event>,
    handle: Handle,
    mail: Receiver<Mail<C::Event>>,
    quit: Sender<()>,

    timers: Timers<C::Event>,
    /// Whether the last event was a timer's. Then mail goes first, so that a fast timer can't hold it up.
    timer_went_last: bool,

    /// When a thread last got the component, in real time.
    turn_start: Instant,

    params: Params<C::Params>,
    /// The events for params that were set, which go before anything else.
    next: VecDeque<C::Event>,
    /// The events listed with `on`: the params each is for, and what makes it.
    on_params: Vec<(&'static [&'static str], fn() -> C::Event)>,
    /// What to bring up to date when a param changes.
    periods: Vec<PeriodParam>,
    nodes: Vec<NodeParam>,
}

/// The timer of an event listed with `every`.
struct PeriodParam {
    timer: Timer,
    period: Period,
    /// What the timer was last started with.
    now: Duration,
}

/// Who an event listed with `from` listens to, when that's a param.
pub(super) struct NodeParam {
    /// The event's number, for `Bus::follow`.
    pub event: usize,
    /// Gets them from the params.
    pub nodes: NodesGetter,
    /// What the hub was last told.
    pub now: Vec<Subscription>,
}

/// Making one.
impl<C: Component> Context<C> {
    pub(super) fn new(
        own: Address<C::Event>,
        handle: Handle,
        mail: Receiver<Mail<C::Event>>,
        params: Params<C::Params>,
        bus: Bus,
        names: Names,
        quit: Sender<()>,
    ) -> Self {
        Self {
            tlm: Tlm::new(bus.clone()),
            names,
            own,
            handle,
            mail,
            quit,
            timers: Timers::new(bus.clone()),
            timer_went_last: false,
            turn_start: Instant::now(),
            params,
            next: VecDeque::new(),
            on_params: Vec::new(),
            periods: Vec::new(),
            nodes: Vec::new(),
            bus,
        }
    }

    /// Adds the events listed with `every`, `after`, `on`, and `from` a param.
    pub(super) fn listen(
        &mut self,
        timed: Vec<(When, fn() -> C::Event)>,
        nodes: Vec<NodeParam>,
        component: &C,
    ) {
        for (when, event) in timed {
            match when {
                When::Every(period) => {
                    let timer = self.timer(event);
                    match period.get(component) {
                        // One of its fields, so it never changes.
                        Some(period) => self.start(&timer, period),
                        None => self.periods.push(PeriodParam { timer, period, now: Duration::ZERO }),
                    }
                }
                When::After(delay) => {
                    let timer = self.timer(event);
                    self.start_once(&timer, delay);
                }
                When::On(_, names) => self.on_params.push((names, event)),
            }
        }
        self.nodes = nodes;
        self.apply_params();
    }

    /// Does what someone asked for, and tells everyone: the operator with a log line, and the other
    /// components with a `ParamChange`.
    fn set_param(&mut self, ParamSet { name, value }: &ParamSet) {
        let param = match self.params.change(name, Some(value)) {
            Ok(param) => param,
            Err(error) => return log!(self, WARN, "Can't set {name}: {error}"),
        };
        log!(self, HI, "{name} = {}", param.value);
        self.send_param(ALL_NODES, &param);

        for (names, event) in &self.on_params {
            if names.contains(&param.name) {
                self.next.push_back(event());
            }
        }
        self.apply_params();
    }

    fn send_param(&self, to: NodeId, param: &ParamInfo) {
        let change = ParamChange { name: param.name.to_string(), value: param.value.to_string() };
        self.bus.send_packed(to, change.pack());
    }

    /// Tells one node about each param that isn't as it started.
    fn answer_ask(&self, node: NodeId) {
        for param in self.params.list().iter().filter(|param| param.value != param.default) {
            self.send_param(node, param);
        }
    }

    /// Brings timers and the hub up to date with the params.
    fn apply_params(&mut self) {
        for each in &mut self.periods {
            let Some(new) = each.period.get(&self.params.now) else { continue };
            if new != each.now {
                each.now = new;
                self.timers.start(&each.timer, new);
            }
        }
        for each in &mut self.nodes {
            let Some(new) = (each.nodes)(&self.params.now) else { continue };
            if new != each.now {
                each.now = new.clone();
                self.bus.follow(each.event, new);
            }
        }
    }
}

/// Events.
impl<C: Component> Context<C> {
    /// The next event, or `None` once the system shuts down. The component waits in the hub, without a
    /// thread, until there is one. If it has had its thread for a millisecond, the
    /// others in line go first.
    ///
    /// Params are set in here, so they never change in the middle of handling an event.
    pub async fn next(&mut self) -> Option<C::Event> {
        loop {
            match self.take() {
                Taken::Event(event) => {
                    if self.turn_is_over() {
                        self.wait(Some(Duration::ZERO)).await;
                    }
                    return Some(event);
                }
                Taken::Quit => return None,
                Taken::Nothing => self.wait(self.timers.next_due()).await,
            }
        }
    }

    /// Takes what's there now, without waiting.
    fn take(&mut self) -> Taken<C::Event> {
        loop {
            if let Some(event) = self.next.pop_front() {
                return Taken::Event(event);
            }

            let mail_first = mem::take(&mut self.timer_went_last);
            if !mail_first {
                if let Some(event) = self.timers.take_due() {
                    self.timer_went_last = true;
                    return Taken::Event(event);
                }
            }
            match self.mail.try_recv() {
                Ok(Mail::Event(event)) => return Taken::Event(*event),
                Ok(Mail::Set(set)) => self.set_param(&set),
                Ok(Mail::Ask(node)) => self.answer_ask(node),
                Ok(Mail::Names(names)) => self.names = *names,
                Ok(Mail::Quit) | Err(TryRecvError::Disconnected) => return Taken::Quit,
                // Back to the timers.
                Err(TryRecvError::Empty) if mail_first => {}
                Err(TryRecvError::Empty) => return Taken::Nothing,
            }
        }
    }

    /// Pauses `run` here, which frees the thread. It goes on once something arrives, or at the time `due`:
    /// zero is as soon as it's its turn.
    async fn wait(&mut self, due: Option<Duration>) {
        self.own.seat.wait(due);
        let mut paused = false;
        poll_fn(move |_| {
            if mem::replace(&mut paused, true) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
        self.turn_start = Instant::now();
    }

    /// Never in a simulation, where real time must not change the order of things.
    fn turn_is_over(&self) -> bool {
        !self.bus.time.is_simulated() && self.turn_start.elapsed() >= TURN
    }
}

/// What there was for a component.
enum Taken<E> {
    Event(E),
    Nothing,
    Quit,
}

/// Timers and sequences.
impl<C: Component> Context<C> {
    /// Creates an idle timer that gives this component `event()` when it fires.
    pub fn timer(&mut self, event: impl Fn() -> C::Event + Send + 'static) -> Timer {
        self.timers.add(event)
    }

    /// Fires repeatedly, first after one `period`. A zero period stops the timer.
    ///
    /// Starting a timer replaces whatever was set before. Once it's stopped, started again, or reset,
    /// nothing arrives from before that.
    pub fn start(&mut self, timer: &Timer, period: Duration) {
        self.timers.start(timer, period);
    }

    /// Fires once, after `delay`. Zero fires right away.
    pub fn start_once(&mut self, timer: &Timer, delay: Duration) {
        self.timers.start_once(timer, delay);
    }

    /// Starts counting again from zero, with the time the timer was last started with. Also restarts
    /// one that was stopped or has fired; does nothing if it was never started.
    pub fn reset(&mut self, timer: &Timer) {
        self.timers.reset(timer);
    }

    /// Makes the timer idle. It can be started again later.
    pub fn stop(&mut self, timer: &Timer) {
        self.timers.stop(timer);
    }

    /// Creates an idle `Sequence`, which plays a `timetable!`.
    pub fn sequence(&mut self) -> Sequence {
        self.timers.add_sequence()
    }

    /// Plays `timetable` from its beginning, in place of whatever was left of the last one. Each event
    /// arrives when it's due, and the component handles its other events in between.
    ///
    /// The time between two events counts from when the first was handed over, so they're never closer
    /// together than the timetable says. If the component is busy, the rest is late instead.
    pub fn play(&mut self, sequence: &Sequence, timetable: Timetable<C::Event>) {
        self.timers.play(sequence, timetable);
    }

    /// Discards the events that are left. None arrive after this.
    pub fn cancel(&mut self, sequence: &Sequence) {
        self.timers.cancel(sequence);
    }

    /// Whether there are events that haven't been handed over yet.
    pub fn is_playing(&self, sequence: &Sequence) -> bool {
        self.timers.is_playing(sequence)
    }
}

/// Everything else.
impl<C: Component> Context<C> {
    /// The time since the system's clock read zero.
    pub fn now(&self) -> Duration {
        self.bus.now()
    }

    /// The name of who sent `message`, such as `gnss_a`. One in another program has no name here, so it's
    /// such as `node 4`.
    pub fn name<T>(&self, message: &Msg<T>) -> Cow<'static, str> {
        self.names.sender(message)
    }

    /// The current param values.
    pub fn params(&self) -> C::Params {
        self.params.now.clone()
    }

    /// The component's own address, for threads it starts.
    pub fn address(&self) -> Address<C::Event> {
        self.own.clone()
    }

    /// Reaches the component itself, as `Instance(Handle)` does the others.
    pub fn handle(&self) -> Handle {
        self.handle.clone()
    }

    /// Asks for the whole program to stop: ends `System::wait`.
    pub fn quit(&self) {
        let _ = self.quit.send(());
    }

    /// For devices that send when they want: calls `read` over and over on a thread of its
    /// own, so it can wait, and gives this component each event it returns. Keep the
    /// returned `Source`: dropping it ends this.
    ///
    /// An error also ends it: it's logged, and `stopped` arrives.
    pub fn source(
        &self,
        mut read: impl FnMut() -> io::Result<C::Event> + Send + 'static,
        stopped: C::Event,
    ) -> Source {
        let (own, bus) = (self.own.clone(), self.bus.clone());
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
                    bus.log(Severity::WARN, format!("Stopped reading: {error}"));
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
