//! Where to reach a component, from anywhere.

use std::sync::mpsc::Sender;

use super::bus::NodeId;
use super::events::{Events, Reader, Subscriptions};
use super::handle::{Ask, Handle};
use super::hub::Seat;
use super::messages::Msg;
use super::params::{ParamSet, ParamTable, Params};

/// What arrives for a component.
pub(super) enum Mail<E> {
    Event(E),
    /// Sets one of its params.
    Set(ParamSet),
    /// Someone wants to know its params.
    Ask(Ask),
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

    /// `params` are for checking what others want to set them to.
    pub(super) fn handle<P>(&self, name: &'static str, params: Params<P>) -> Handle
    where
        E: Events,
        P: ParamTable + Clone + Send + Sync + 'static,
    {
        let to = self.clone();
        let commands = Subscriptions::<E>::new().commands;
        let check = move |name: &str, raw: Option<&str>| {
            params.clone().change(name, raw).map(|param| param.value)
        };
        Handle::new(name, self.id, commands, check, move |ask| to.deliver(Mail::Ask(ask)))
    }
}

// Not derived, because that would need `E: Clone`.
impl<E> Clone for Address<E> {
    fn clone(&self) -> Self {
        Self { id: self.id, tx: self.tx.clone(), seat: self.seat.clone() }
    }
}
