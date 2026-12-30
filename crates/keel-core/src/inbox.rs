//! How things reach a component: its inbox, and the address that others send to.

use std::any::Any;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::mem;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Duration;

use super::bus::{NodeId, Port};
use super::events::Events;
use super::handle::{Call, Handle, Host};
use super::log::Emitter;
use super::messages::Message;
use super::system::Component;
use super::timer::{Timer, Timers};
use super::when::When;

/// What actually travels on an instance's channel.
pub(super) enum Mail<E> {
    Event(E),
    Call(Call),
    Quit,
}

/// Where to reach an instance.
pub struct Address<E> {
    /// For sending it messages with `ctx.bus`.
    pub id: NodeId,
    pub(super) tx: Sender<Mail<E>>,
}

impl<E> Address<E> {
    /// `false` if the instance has stopped.
    pub fn send(&self, event: E) -> bool {
        self.tx.send(Mail::Event(event)).is_ok()
    }

    /// Passes on what `events` makes of each message. It runs on the pipe's thread, so the component
    /// only wakes for messages it wants.
    pub(super) fn listener(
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

    pub(super) fn handle(&self, name: &'static str) -> Handle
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

/// An instance's events: `while let Some(event) = rx.next().await`. The loop ends when the system
/// shuts down.
///
/// Calls from `Handle`s run on the way, on the component's own thread, so params never
/// change in the middle of handling an event.
pub struct Inbox<C: Component> {
    rx: Receiver<Mail<C::Event>>,
    params: Rc<RefCell<C::Params>>,
    /// Params that were set but the component hasn't been told about yet.
    changed: VecDeque<&'static str>,
    timers: Rc<Timers<C::Event>>,
    /// Whether the last event was a timer's. Then what's in `rx` goes first, so that a fast timer
    /// can't hold it up.
    fired: bool,
    /// Run after a param may have changed. Each remembers what it last saw, and acts if that's new.
    watching: Vec<Box<dyn FnMut(&C::Params)>>,
    /// For the events listed with `after`. Kept because dropping a timer cancels it.
    _once: Vec<Timer>,
    /// The events listed with `on`: the params each is for, and what makes it.
    on_params: Vec<(&'static [&'static str], fn() -> C::Event)>,
    /// Events for a param that was set, which go before what's in `rx`.
    next: VecDeque<C::Event>,
    log: Emitter,
    bus: Port,
}

/// The node that an event listed with `from` listens to, when that's a param.
pub(super) struct NodeParam {
    /// The event's number, for `Port::follow`.
    pub event: usize,
    /// Gets the node from the params.
    pub node: Box<dyn Fn(&dyn Any) -> Option<NodeId> + Send>,
    /// What the bus was last told.
    pub now: NodeId,
}

impl<C: Component> Inbox<C> {
    pub(super) fn new(
        rx: Receiver<Mail<C::Event>>,
        params: Rc<RefCell<C::Params>>,
        timers: Rc<Timers<C::Event>>,
        log: Emitter,
        bus: Port,
    ) -> Self {
        Self {
            rx,
            params,
            changed: VecDeque::new(),
            timers,
            fired: false,
            watching: Vec::new(),
            _once: Vec::new(),
            on_params: Vec::new(),
            next: VecDeque::new(),
            log,
            bus,
        }
    }

    /// Adds an event listed with `every`, `after`, or `on`. Those with `every` start at the next
    /// `update_watching`.
    pub(super) fn add_timed(&mut self, when: When, event: fn() -> C::Event) {
        match when {
            When::Every(period) => {
                let timer = self.timers.add(move |_| Some(event()));
                let mut now = Duration::ZERO;
                self.watching.push(Box::new(move |params: &C::Params| {
                    let Some(new) = period.get(params) else { return };
                    if new != now {
                        now = new;
                        timer.start(new);
                    }
                }));
            }
            When::After(delay) => {
                let timer = self.timers.add(move |_| Some(event()));
                timer.start_once(delay);
                self._once.push(timer);
            }
            When::On(_, names) => self.on_params.push((names, event)),
        }
    }

    /// Tells the bus whenever the param changes which node to listen to.
    pub(super) fn add_node(&mut self, NodeParam { event, node, mut now }: NodeParam) {
        let bus = self.bus.clone();
        self.watching.push(Box::new(move |params: &C::Params| {
            let Some(new) = node(params) else { return };
            if new != now {
                now = new;
                bus.follow(event, new);
            }
        }));
    }

    /// Brings timers and the bus up to date with the params.
    pub(super) fn update_watching(&mut self) {
        let params = self.params.borrow();
        self.watching.iter_mut().for_each(|watch| watch(&params));
    }

    /// The next event, or `None` once the system shuts down. The component's thread sleeps until
    /// there is one.
    pub async fn next(&mut self) -> Option<C::Event> {
        loop {
            if let Some(event) = self.next.pop_front() {
                return Some(event);
            }
            if let Some(name) = self.changed.pop_front() {
                let listed = self.on_params.iter().filter(|(names, _)| names.contains(&name));
                self.next.extend(listed.map(|(_, event)| event()));
                continue;
            }
            let mail_first = mem::take(&mut self.fired);
            if !mail_first {
                if let Some(event) = self.timers.take_due() {
                    self.fired = true;
                    return Some(event);
                }
            }
            // With `mail_first`, only looks at what's already there, then comes back for the timers.
            let wait = if mail_first { Duration::ZERO } else { self.timers.wait() };
            let mail = match self.rx.recv_timeout(wait) {
                Ok(mail) => mail,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return None,
            };
            match mail {
                Mail::Event(event) => return Some(event),
                Mail::Call(call) => {
                    call(&mut Host {
                        params: &mut *self.params.borrow_mut(),
                        log: &self.log,
                        bus: &self.bus,
                        changed: &mut self.changed,
                    });
                    self.update_watching();
                }
                Mail::Quit => return None,
            }
        }
    }
}
