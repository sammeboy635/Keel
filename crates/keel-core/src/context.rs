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
use super::clock::Time;
use super::entry::{log, LogPacket, Severity};
use super::events::NodesGetter;
use super::handle::Handle;
use super::handles::Handles;
use super::messages::{Contents, Msg, Packed};
use super::params::{ParamAsk, ParamChange, ParamInfo, ParamSet, ParamTable, Params};
use super::router::{check_sendable, NodeId, Subscription, ALL_NODES};
use super::schema::Schema;
use super::system::Component;
use super::timer::{Due, Timers};
use super::tlm::{Changes, Tlm};
use super::when::{Period, When};

/// How long a component keeps its thread while there's more for it. Then the others in line get a turn.
/// Shorter is fairer, but each turn costs a few microseconds.
const TURN: Duration = Duration::from_millis(1);

/// What a running instance gets from the system. It belongs to the component alone.
///
/// `while let Some(event) = ctx.next().await` gives the component its events.
pub struct Context<C: Component> {
    /// The instance's telemetry. Read its fields directly; change them with `tlm!`.
    pub tlm: Tlm<C::Tlm>,
    /// Reaches every instance, also this one, and says how it is if it's kept up to date. `ctx.name` looks
    /// up who sent a message.
    pub handles: Handles,
    /// Stops and resets the events listed with `every` and `after`, and plays sequences.
    pub timers: Timers<C::Event>,
    time: Time,
    own: Address<C::Event>,
    mail: Receiver<Mail<C::Event>>,
    quit: Sender<()>,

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
    timer: usize,
    period: Period,
    /// What the timer was last started with.
    now: Duration,
}

/// Who an event listed with `from` listens to, when that's a param.
pub(super) struct NodeParam {
    /// The event's number, for `Seat::follow`.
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
        mail: Receiver<Mail<C::Event>>,
        params: Params<C::Params>,
        time: Time,
        handles: Handles,
        quit: Sender<()>,
    ) -> Self {
        let mut ctx = Self {
            tlm: Tlm::new(),
            handles,
            own,
            mail,
            quit,
            timers: Timers::new(time.clone()),
            timer_went_last: false,
            turn_start: Instant::now(),
            params,
            next: VecDeque::new(),
            on_params: Vec::new(),
            periods: Vec::new(),
            nodes: Vec::new(),
            time,
        };
        // Sends what it starts as.
        ctx.update_tlm(|_| {});
        ctx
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
                    let timer = self.timers.add(event);
                    match period.get(component) {
                        // One of its fields, so it never changes.
                        Some(period) => self.timers.start(timer, period),
                        None => self.periods.push(PeriodParam { timer, period, now: Duration::ZERO }),
                    }
                }
                When::After(delay) => {
                    let timer = self.timers.add(event);
                    self.timers.start_once(timer, delay);
                }
                When::On(_, names) => self.on_params.push((names, event)),
            }
        }
        self.nodes = nodes;
        self.apply_params();
    }

    /// Handles a message that's for keel, not for the component.
    fn handle_message(&mut self, message: &Msg) {
        if let Some(set) = message.decode::<ParamSet>() {
            self.set_param(&set);
        } else if message.decode::<ParamAsk>().is_some() {
            self.answer_ask(message.src);
        } else {
            log!(self, WARN, "Not one of my commands: {} from node {}", message.schema.name, message.src);
        }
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
        self.send_packed(to, change.pack());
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
                self.timers.start(each.timer, new);
            }
        }
        for each in &mut self.nodes {
            let Some(new) = (each.nodes)(&self.params.now) else { continue };
            if new != each.now {
                each.now = new.clone();
                self.own.seat.follow(each.event, new);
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
                if let Some(Due { event, warning }) = self.timers.take_due() {
                    if let Some(warning) = warning {
                        self.log(Severity::WARN, warning);
                    }
                    self.timer_went_last = true;
                    return Taken::Event(event);
                }
            }
            match self.mail.try_recv() {
                Ok(Mail::Event(event)) => return Taken::Event(*event),
                Ok(Mail::Keel(message)) => self.handle_message(&message),
                Ok(Mail::SourceFailed(failed)) => {
                    let (error, stopped) = *failed;
                    log!(self, WARN, "Stopped reading: {error}");
                    return Taken::Event(stopped);
                }
                Ok(Mail::Handles(handles)) => self.handles.add_new(*handles),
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
        !self.time.is_simulated() && self.turn_start.elapsed() >= TURN
    }
}

/// What there was for a component.
enum Taken<E> {
    Event(E),
    Nothing,
    Quit,
}

/// Everything else.
impl<C: Component> Context<C> {
    /// Sends `message` to one node, or to every other node if `dst` is `ALL_NODES`. Who sent it and when is
    /// filled in. `send!` does the same.
    ///
    /// Returns whether it was taken, not whether it arrived: `false` if the system has shut down.
    pub fn send<M: Contents>(&self, dst: NodeId, message: &M) -> bool {
        check_sendable::<M>();
        self.send_packed(dst, message.pack())
    }

    /// Sends anything, unchecked.
    pub(super) fn send_packed(&self, dst: NodeId, contents: Packed) -> bool {
        self.own.seat.send(Msg { at: self.now(), src: self.own.id, origin: None, dst, contents })
    }

    /// Logs one line, for a severity that's only known at run time. Otherwise there's `log!`.
    pub fn log(&self, severity: Severity, text: impl Into<String>) {
        let line = LogPacket { severity, message: text.into() };
        self.send_packed(ALL_NODES, line.pack());
    }

    /// Changes any number of telemetry fields together. Each changed field that has log text writes one
    /// line, showing the values after the change. If nothing is different, nothing is sent, so there's no
    /// need to check first. `tlm!` is shorter for simple changes.
    pub fn update_tlm(&mut self, change: impl FnOnce(&mut C::Tlm)) {
        let Changes { lines, table } = self.tlm.update(change);
        for line in lines {
            self.send_packed(ALL_NODES, line.pack());
        }
        if let Some(table) = table {
            self.send_packed(ALL_NODES, table);
        }
    }

    /// Sends everyone what `Msg::to_bytes` made in another program, if it's one of these `types` and isn't
    /// malformed. It's from this node, but a log line and telemetry also say when that was and whose, as the
    /// other program had it.
    pub fn pass_on(&self, data: &[u8], types: &[Schema]) {
        let Some(mut message) = Msg::from_bytes(data, types) else { return };
        message.src = self.own.id;
        if message.origin.is_none() {
            message.at = self.now();
        }
        self.own.seat.send(message);
    }

    /// The time since the system's clock read zero.
    pub fn now(&self) -> Duration {
        self.time.now()
    }

    /// The name of who sent `message`, such as `gnss_a`. One in another program has no name here, so it's
    /// such as `node 4`.
    pub fn name<T>(&self, message: &Msg<T>) -> Cow<'static, str> {
        self.handles.name(message)
    }

    /// The current param values.
    pub fn params(&self) -> C::Params {
        self.params.now.clone()
    }

    /// The component's own address, for threads it starts.
    pub fn address(&self) -> Address<C::Event> {
        self.own.clone()
    }

    /// Reaches the component itself. `ctx.handles` has the others too.
    pub fn handle(&self) -> Handle {
        self.handles.get(self.own.id).expect("`ctx.handles` has every instance").clone()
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
        let own = self.own.clone();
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
                    own.deliver(Mail::SourceFailed(Box::new((error, stopped))));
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
