//! How every instance is now, for components that show or change all of them.

use std::slice;

use super::handle::Handle;
use super::hub::InstanceStopped;
use super::messages::Msg;
use super::params::ParamChange;

/// A `Handle` to every instance, kept up to date.
///
/// Its component adds each `Instance(Handle)`, and passes on what it hears: with `update` if that's every
/// `Msg`, or else with `param_changed`. To also have what was set before it started, it sends everyone a
/// `ParamAsk`. For only names, there's `ctx.name`.
#[derive(Default)]
pub struct Handles(Vec<Handle>);

impl Handles {
    /// Adds one, or replaces the one it already has for that instance.
    pub fn add(&mut self, handle: Handle) {
        match self.0.iter_mut().find(|known| known.id == handle.id) {
            Some(known) => *known = handle,
            None => self.0.push(handle),
        }
    }

    /// Notes what `message` says about an instance: its telemetry, that a param was set, or that it stopped.
    /// Gives that instance, or `None` if it's any other message.
    pub fn update(&mut self, message: &Msg) -> Option<&Handle> {
        if message.is_tlm() {
            let handle = self.sender(message)?;
            handle.tlm = Some(Box::new(message.clone()));
            return Some(handle);
        }
        if let Some(change) = message.open::<ParamChange>() {
            return self.param_changed(&change);
        }
        let InstanceStopped { id } = message.decode()?;
        let handle = self.0.iter_mut().find(|handle| handle.id == id)?;
        handle.running = false;
        Some(handle)
    }

    /// Notes a param's new value, and gives the instance that it's from.
    pub fn param_changed(&mut self, change: &Msg<ParamChange>) -> Option<&Handle> {
        let handle = self.sender(change)?;
        handle.param_changed(change);
        Some(handle)
    }

    fn sender<T>(&mut self, message: &Msg<T>) -> Option<&mut Handle> {
        self.0.iter_mut().find(|handle| handle.sent(message))
    }

    /// All of them, in the order they were added.
    pub fn iter(&self) -> slice::Iter<'_, Handle> {
        self.0.iter()
    }

    /// The one with this name.
    pub fn find(&self, name: &str) -> Option<&Handle> {
        self.iter().find(|handle| handle.name == name)
    }

    /// The latest telemetry from each instance that has any.
    pub fn tlm(&self) -> impl Iterator<Item = &Msg> {
        self.iter().filter_map(|handle| handle.tlm.as_deref())
    }
}
