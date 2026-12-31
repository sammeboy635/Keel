//! Every instance and its params, for the console and the web page.

use std::slice;

use keel_core::hub::InstanceStopped;
use keel_core::params::ParamChange;
use keel_core::prelude::*;
use keel_core::schema::Value;

/// Every instance, kept up to date.
///
/// Its component adds each `Instance(Handle)`, and passes on every `ParamChange` and `InstanceStopped`. When
/// it starts, it sends everyone a `ParamAsk`, for what was set before that.
#[derive(Default)]
pub struct Instances(Vec<Instance>);

/// One instance as it is now.
pub struct Instance {
    /// Its params have the values that they're set to now.
    pub handle: Handle,
    /// Whether it hasn't stopped.
    pub running: bool,
}

impl Instances {
    pub fn add(&mut self, handle: Handle) {
        self.0.push(Instance { handle, running: true });
    }

    pub fn param_changed(&mut self, change: &Msg<ParamChange>) {
        let instance = self.0.iter_mut().find(|instance| instance.handle.name == change.source);
        let mut params = instance.into_iter().flat_map(|instance| &mut instance.handle.params);
        if let Some(param) = params.find(|param| param.name == change.name) {
            param.value = Value::Text(change.value.clone());
        }
    }

    pub fn instance_stopped(&mut self, InstanceStopped { id }: InstanceStopped) {
        if let Some(instance) = self.0.iter_mut().find(|instance| instance.handle.id == id) {
            instance.running = false;
        }
    }

    pub fn iter(&self) -> slice::Iter<'_, Instance> {
        self.0.iter()
    }

    pub fn find(&self, name: &str) -> Option<&Instance> {
        self.iter().find(|instance| instance.handle.name == name)
    }

    /// Names a node, so messages read `-> health` and not `-> 4`.
    pub fn node_name(&self, id: NodeId) -> String {
        match self.iter().find(|instance| instance.handle.id == id) {
            _ if id == ALL_NODES => "all".to_string(),
            Some(instance) => instance.handle.name.to_string(),
            None => format!("node {id}"),
        }
    }
}
