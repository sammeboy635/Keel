//! Everything a running component has: what arrives for it, its params, telemetry, and timers.

use std::any::Any;
use std::collections::VecDeque;
use std::future::poll_fn;
use std::io;
use std::mem;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::task::Poll;
use std::thread;
use std::time::Duration;

use super::address::{Address, Mail};
use super::bus::{NodeId, Port};
use super::entry::Severity;
use super::handle::{Handle, Host};
use super::log::Emitter;
use super::sequence::{Sequence, Timetable};
use super::system::Component;
use super::timer::{Timer, Timers};
use super::tlm::Tlm;
use super::when::{Period, When};

/// What a running instance gets from the system. It belongs to the component alone.
///
/// `while let Some(event) = ctx.next().await` gives the component its events.
pub struct Context<C: Component> {
    /// The instance's name.
    pub name: &'static str,
    /// Writes log lines.
    pub log: Emitter,
    /// Sends messages to other nodes.
    pub bus: Port,
    /// The instance's telemetry. Read its fields directly; change them with `update`.
    pub tlm: Tlm<C::Tlm>,
    own: Address<C::Event>,
    mail: Receiver<Mail<C::Event>>,
    quit: Sender<()>,

    timers: Timers<C::Event>,
    /// Whether the last event was a timer's. Then mail goes first, so that a fast timer can't hold it up.
    timer_went_last: bool,

    params: C::Params,
    /// Params that were set but the component hasn't been told about yet.
    changed: VecDeque<&'static str>,
    /// The events for those, which go before anything else.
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

/// The node that an event listed with `from` listens to, when that's a param.
pub(super) struct NodeParam {
    /// The event's number, for `Port::follow`.
    pub event: usize,
    /// Gets the node from the params.
    pub node: Box<dyn Fn(&dyn Any) -> Option<NodeId> + Send>,
    /// What the hub was last told.
    pub now: NodeId,
}

/// Making one.
impl<C: Component> Context<C> {
    pub(super) fn new(
        name: &'static str,
        own: Address<C::Event>,
        mail: Receiver<Mail<C::Event>>,
        log: Emitter,
        quit: Sender<()>,
    ) -> Self {
        Self {
            name,
            bus: Port::new(log.clone()),
            tlm: Tlm::new(log.clone()),
            own,
            mail,
            quit,
            timers: Timers::new(log.clone()),
            timer_went_last: false,
            params: C::Params::default(),
            changed: VecDeque::new(),
            next: VecDeque::new(),
            on_params: Vec::new(),
            periods: Vec::new(),
            nodes: Vec::new(),
            log,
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

    /// Brings timers and the hub up to date with the params.
    fn apply_params(&mut self) {
        for each in &mut self.periods {
            let Some(new) = each.period.get(&self.params) else { continue };
            if new != each.now {
                each.now = new;
                self.timers.start(&each.timer, new);
            }
        }
        for each in &mut self.nodes {
            let Some(new) = (each.node)(&self.params) else { continue };
            if new != each.now {
                each.now = new;
                self.bus.follow(each.event, new);
            }
        }
    }
}

/// Events.
impl<C: Component> Context<C> {
    /// The next event, or `None` once the system shuts down. The component waits in the hub, without a
    /// thread, until there is one.
    ///
    /// Calls from `Handle`s run in here, so params never change in the middle of handling an event.
    pub async fn next(&mut self) -> Option<C::Event> {
        loop {
            match self.take() {
                Taken::Event(event) => return Some(event),
                Taken::Quit => return None,
                Taken::Nothing => self.wait().await,
            }
        }
    }

    /// Takes what's there now, without waiting.
    fn take(&mut self) -> Taken<C::Event> {
        loop {
            if let Some(event) = self.next.pop_front() {
                return Taken::Event(event);
            }
            if let Some(name) = self.changed.pop_front() {
                let listed = self.on_params.iter().filter(|(names, _)| names.contains(&name));
                self.next.extend(listed.map(|(_, event)| event()));
                continue;
            }

            let mail_first = mem::take(&mut self.timer_went_last);
            if !mail_first {
                if let Some(event) = self.timers.take_due() {
                    self.timer_went_last = true;
                    return Taken::Event(event);
                }
            }
            match self.mail.try_recv() {
                Ok(Mail::Event(event)) => return Taken::Event(event),
                Ok(Mail::Call(call)) => {
                    call(&mut Host {
                        params: &mut self.params,
                        log: &self.log,
                        bus: &self.bus,
                        changed: &mut self.changed,
                    });
                    self.apply_params();
                }
                Ok(Mail::Quit) | Err(TryRecvError::Disconnected) => return Taken::Quit,
                // Back to the timers.
                Err(TryRecvError::Empty) if mail_first => {}
                Err(TryRecvError::Empty) => return Taken::Nothing,
            }
        }
    }

    /// Pauses `run` here, which frees the thread. It goes on once the hub has something for it.
    async fn wait(&mut self) {
        self.own.seat.wait(self.timers.next_due());
        let mut paused = false;
        poll_fn(move |_| {
            if mem::replace(&mut paused, true) {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await;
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
        self.log.now()
    }

    /// The current param values.
    pub fn params(&self) -> C::Params {
        self.params.clone()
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
