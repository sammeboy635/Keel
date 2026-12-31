//! A handle to every instance, for components that show or change all of them.

use std::slice;

use keel_core::hub::InstanceStopped;
use keel_core::params::ParamChange;
use keel_core::prelude::*;

/// A `Handle` to every instance, kept up to date.
///
/// Its component adds each `Instance(Handle)`, and passes on what it hears: with `update` if that's every
/// `Msg`, or else with `param_changed`. To also have what was set before it started, it sends everyone a
/// `ParamAsk`.
#[derive(Default)]
pub struct Handles(Vec<Handle>);

impl Handles {
    pub fn add(&mut self, handle: Handle) {
        self.0.push(handle);
    }

    /// Notes what `message` says about an instance: that a param was set, or that it stopped. Gives that
    /// instance, or `None` if it's any other message.
    pub fn update(&mut self, message: &Msg) -> Option<&Handle> {
        if let Some(change) = message.open::<ParamChange>() {
            return self.param_changed(&change);
        }
        let InstanceStopped { id } = message.decode()?;
        let handle = self.with_id(id)?;
        handle.running = false;
        Some(handle)
    }

    /// Notes a param's new value, and gives the instance that it's from.
    pub fn param_changed(&mut self, change: &Msg<ParamChange>) -> Option<&Handle> {
        let handle = self.with_id(change.src)?;
        handle.param_changed(change);
        Some(handle)
    }

    fn with_id(&mut self, id: NodeId) -> Option<&mut Handle> {
        self.0.iter_mut().find(|handle| handle.id == id)
    }

    pub fn iter(&self) -> slice::Iter<'_, Handle> {
        self.0.iter()
    }

    pub fn find(&self, name: &str) -> Option<&Handle> {
        self.iter().find(|handle| handle.name == name)
    }

    /// Names a node, so messages read `-> health` and not `-> 4`.
    pub fn node_name(&self, id: NodeId) -> String {
        match self.iter().find(|handle| handle.id == id) {
            _ if id == ALL_NODES => "all".to_string(),
            Some(handle) => handle.name.to_string(),
            None => format!("node {id}"),
        }
    }
}
