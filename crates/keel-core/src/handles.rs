//! Every instance in the program, for those that show, change, or name the others.

use std::borrow::Cow;
use std::slice;
use std::sync::Arc;

use super::router::{NodeId, ALL_NODES};
use super::handle::Handle;
use super::hub::{InstanceStarted, InstanceStopped};
use super::messages::Msg;
use super::params::ParamChange;
use super::system::KEEL;

/// A `Handle` to every instance, `ctx.handles`, also to the component's own. They're in the order they were
/// spawned. Each new one is added before that instance runs, so whoever gets a message from it knows its name.
///
/// They say how each instance started. A component that needs to know how they are now passes on what it
/// hears: with `ctx.handles.update` if that's every `Msg`, or else with `param_changed`. To also have what
/// was set before it started, it sends everyone a `ParamAsk`.
///
/// Every component has the same list in memory, until it updates its own.
#[derive(Clone, Default)]
pub struct Handles {
    list: Arc<Vec<Handle>>,
    /// Whether this one has been updated, so it's no longer the same as everyone's.
    updated: bool,
}

impl Handles {
    /// These and one more.
    pub(super) fn with(&self, new: Handle) -> Self {
        let list = self.iter().cloned().chain([new]).collect();
        Self { list: Arc::new(list), updated: false }
    }

    /// Adds those that are new in `all`, which is everyone's list.
    pub(super) fn add_new(&mut self, all: Self) {
        if self.updated {
            let new = &all.list[self.list.len()..];
            Arc::make_mut(&mut self.list).extend_from_slice(new);
        } else {
            *self = all;
        }
    }

    /// Notes what `message` says about an instance: its telemetry, that a param was set, or that it stopped.
    /// Gives that instance, also if the message says that it started, or `None` if it's any other message.
    pub fn update(&mut self, message: &Msg) -> Option<&Handle> {
        if message.is_tlm() {
            let handle = self.change(|handle| handle.sent(message))?;
            handle.tlm = Some(Box::new(message.clone()));
            return Some(handle);
        }
        if let Some(change) = message.open::<ParamChange>() {
            return self.param_changed(&change);
        }
        if let Some(InstanceStarted { id }) = message.decode() {
            return self.get(id);
        }
        let InstanceStopped { id } = message.decode()?;
        let handle = self.change(|handle| handle.id == id)?;
        handle.running = false;
        Some(handle)
    }

    /// Notes a param's new value, and gives the instance that it's from.
    pub fn param_changed(&mut self, change: &Msg<ParamChange>) -> Option<&Handle> {
        let handle = self.change(|handle| handle.sent(change))?;
        handle.param_changed(change);
        Some(handle)
    }

    /// The one that `is_it` picks, to change it.
    fn change(&mut self, is_it: impl Fn(&Handle) -> bool) -> Option<&mut Handle> {
        let index = self.iter().position(is_it)?;
        self.updated = true;
        // The first time, this makes a list of its own.
        Some(&mut Arc::make_mut(&mut self.list)[index])
    }

    /// All of them.
    pub fn iter(&self) -> slice::Iter<'_, Handle> {
        self.list.iter()
    }

    /// The one with this name.
    pub fn find(&self, name: &str) -> Option<&Handle> {
        self.iter().find(|handle| handle.name == name)
    }

    /// The one with this ID.
    pub fn get(&self, id: NodeId) -> Option<&Handle> {
        self.iter().find(|handle| handle.id == id)
    }

    /// The latest telemetry from each instance that has any.
    pub fn tlm(&self) -> impl Iterator<Item = &Msg> {
        self.iter().filter_map(|handle| handle.tlm.as_deref())
    }

    /// Who sent `message`, as `ctx.name` gives it. This is for functions that don't have the `ctx`.
    pub fn name<T>(&self, message: &Msg<T>) -> Cow<'static, str> {
        match message.origin {
            _ if message.origin.unwrap_or(message.src) == ALL_NODES => KEEL.into(),
            Some(elsewhere) => format!("node {elsewhere}").into(),
            None => self.name_of(message.src),
        }
    }

    /// Who a message is for, such as `health`, or `all`. If there's no such instance, it's such as `node 4`.
    pub fn name_of(&self, id: NodeId) -> Cow<'static, str> {
        match self.get(id) {
            _ if id == ALL_NODES => "all".into(),
            Some(handle) => handle.name.into(),
            None => format!("node {id}").into(),
        }
    }
}
