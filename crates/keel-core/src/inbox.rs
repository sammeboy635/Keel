//! How things reach a component: its inbox, and the address that others send to.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender};

use super::bus::{NodeId, Port};
use super::events::Events;
use super::handle::{Call, Handle, Host};
use super::log::Emitter;
use super::messages::Message;
use super::sequence::Sequences;
use super::system::Component;
use super::timer::{Running, Timer};

/// What actually travels on an instance's channel.
pub(super) enum Mail<E> {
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
    pub(super) rx: Receiver<Mail<C::Event>>,
    pub(super) params: Rc<RefCell<C::Params>>,
    /// Params that were set but the component hasn't been told about yet.
    pub(super) changed: VecDeque<&'static str>,
    /// For leaving out events of timers that have since been stopped or started again.
    pub(super) running: Running,
    pub(super) sequences: Rc<Sequences<C::Event>>,
    /// Run after a param may have changed. Each remembers what it last saw, and acts if that's new.
    pub(super) watching: Vec<Box<dyn FnMut(&C::Params)>>,
    /// For the events listed with `after`. Kept because dropping a timer cancels it.
    pub(super) _once: Vec<Timer>,
    /// The events listed with `on`: the params each is for, and what makes it.
    pub(super) on_params: Vec<(&'static [&'static str], fn() -> C::Event)>,
    /// Events for a param that was set, which go before what's in `rx`.
    pub(super) next: VecDeque<C::Event>,
    pub(super) log: Emitter,
    pub(super) bus: Port,
}

impl<C: Component> Inbox<C> {
    /// Brings timers and the bus up to date with the params.
    pub(super) fn update_watching(&mut self) {
        let params = self.params.borrow();
        self.watching.iter_mut().for_each(|watch| watch(&params));
    }

    /// Whether `start` is still the timer's latest.
    fn is_current(&self, timer: u32, start: u32) -> bool {
        self.running.borrow().get(&timer) == Some(&start)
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
