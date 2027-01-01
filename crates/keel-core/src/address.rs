//! Where to reach a component, from anywhere.

use std::io;
use std::sync::mpsc::Sender;

use super::router::NodeId;
use super::events::Reader;
use super::handles::Handles;
use super::hub::Seat;
use super::messages::Msg;

/// What arrives for a component. The large ones are in a box, because the channel sets aside room for 31 of
/// these, each as big as the largest.
pub(super) enum Mail<E> {
    /// For the component itself.
    Event(Box<E>),
    /// A message that keel handles for it: a `ParamSet`, a `ParamAsk`, or a command it doesn't have.
    Keel(Box<Msg>),
    /// Why one of its sources ended, and the event for that.
    SourceFailed(Box<(io::Error, E)>),
    /// Everyone's handles, with one more that's about to start.
    Handles(Box<Handles>),
    Quit,
}

/// Where to reach an instance.
pub struct Address<E> {
    /// For sending it messages with `send!`.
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

    /// Passes on what `event` makes of each message. The hub runs it, so the component only wakes for
    /// messages it wants.
    pub(super) fn listener(&self, event: Reader<E>) -> impl Fn(&Msg) -> bool + Send + 'static
    where
        E: Send + 'static,
    {
        let to = self.clone();
        move |message| event(message).is_none_or(|event| to.send(event))
    }
}

// Not derived, because that would need `E: Clone`.
impl<E> Clone for Address<E> {
    fn clone(&self) -> Self {
        Self { id: self.id, tx: self.tx.clone(), seat: self.seat.clone() }
    }
}
