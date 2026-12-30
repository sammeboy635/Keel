//! Where to reach a component, from anywhere.

use std::sync::mpsc::Sender;

use super::bus::NodeId;
use super::events::Events;
use super::handle::{Call, Handle};
use super::hub::Seat;
use super::messages::Message;

/// What arrives for a component.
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
    pub(super) seat: Seat,
}

impl<E> Address<E> {
    /// `false` if the instance has stopped.
    pub fn send(&self, event: E) -> bool {
        self.deliver(Mail::Event(event))
    }

    pub(super) fn deliver(&self, mail: Mail<E>) -> bool {
        let sent = self.tx.send(mail).is_ok();
        if sent {
            self.seat.wake();
        }
        sent
    }

    /// Passes on what `events` makes of each message. The hub runs it, so the component only wakes for
    /// messages it wants.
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
        let (caller, to) = (self.clone(), self.clone());
        Handle::new(name, self.id, move |call| caller.deliver(Mail::Call(call)))
            .with_commands(move |cmd| to.send(E::command(cmd)))
    }
}

// Not derived, because that would need `E: Clone`.
impl<E> Clone for Address<E> {
    fn clone(&self) -> Self {
        Self { id: self.id, tx: self.tx.clone(), seat: self.seat.clone() }
    }
}
