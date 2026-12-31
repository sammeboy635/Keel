//! What each instance is called.

use std::borrow::Cow;
use std::sync::Arc;

use super::bus::{NodeId, ALL_NODES};
use super::messages::Msg;
use super::system::KEEL;

/// The name and ID of every instance, `ctx.names`. Normally used with `ctx.name`; this is for functions that
/// don't have the `ctx`.
///
/// The list never changes. For each new instance there's a new list, which every component gets before that
/// instance runs. So whoever gets a message from it knows its name.
#[derive(Debug, Clone, Default)]
pub struct Names(Arc<[(NodeId, &'static str)]>);

impl Names {
    /// These and one more.
    pub(super) fn with(&self, id: NodeId, name: &'static str) -> Self {
        Self(self.0.iter().copied().chain([(id, name)]).collect())
    }

    /// Who sent `message`. One in another program has no name here, so it's such as `node 4`.
    pub fn sender<T>(&self, message: &Msg<T>) -> Cow<'static, str> {
        match message.origin {
            _ if message.origin.unwrap_or(message.src) == ALL_NODES => KEEL.into(),
            Some(elsewhere) => format!("node {elsewhere}").into(),
            None => self.of(message.src),
        }
    }

    /// Who a message is for, such as `health`, or `all`. If there's no such instance, it's such as `node 4`.
    pub fn of(&self, id: NodeId) -> Cow<'static, str> {
        match self.0.iter().find(|(known, _)| *known == id) {
            _ if id == ALL_NODES => "all".into(),
            Some((_, name)) => (*name).into(),
            None => format!("node {id}").into(),
        }
    }
}
