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
pub struct Instances(Vec<Handle>);

impl Instances {
    pub fn add(&mut self, handle: Handle) {
        self.0.push(handle);
    }

    pub fn param_changed(&mut self, change: &Msg<ParamChange>) {
        let handle = self.0.iter_mut().find(|handle| handle.name == change.source);
        let mut params = handle.into_iter().flat_map(|handle| &mut handle.params);
        if let Some(param) = params.find(|param| param.name == change.name) {
            param.value = Value::Text(change.value.clone());
        }
    }

    pub fn instance_stopped(&mut self, InstanceStopped { id }: InstanceStopped) {
        if let Some(handle) = self.0.iter_mut().find(|handle| handle.id == id) {
            handle.running = false;
        }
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
