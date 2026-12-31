//! Where to reach a component, from anywhere.

use std::sync::mpsc::Sender;

use super::bus::NodeId;
use super::events::Reader;
use super::hub::Seat;
use super::messages::Msg;
use super::params::ParamSet;

/// What arrives for a component. The large ones are in a box, because the channel sets aside room for 31 of
/// these, each as big as the largest.
pub(super) enum Mail<E> {
    Event(Box<E>),
    /// Sets one of its params.
    Set(Box<ParamSet>),
    /// This node wants to know which of its params aren't as they started.
    Ask(NodeId),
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
        self.deliver(Mail::Event(Box::new(event)))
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
        events: Vec<Reader<E>>,
    ) -> impl Fn(&Msg) -> bool + Send + 'static
    where
        E: Send + 'static,
    {
        let to = self.clone();
        move |message| {
            let wanted = events.iter().filter_map(|event| event(message));
            wanted.fold(true, |sent, event| to.send(event) && sent)
        }
    }
}

// Not derived, because that would need `E: Clone`.
impl<E> Clone for Address<E> {
    fn clone(&self) -> Self {
        Self { id: self.id, tx: self.tx.clone(), seat: self.seat.clone() }
    }
}
