//! Reaching other instances: how features such as params, commands, and health are built.

use std::sync::Arc;

use super::bus::{Bus, NodeId};
use super::commands::CommandMeta;
use super::error::Rejected;
use super::messages::{Contents, Msg};
use super::params::{ParamChange, ParamInfo, ParamSet, ParamTable, Params};
use super::schema::Value;

/// Checks a param's name and new value, or its reset, and gives the value it would have.
type Check = dyn Fn(&str, Option<&str>) -> Result<Value, Rejected> + Send + Sync;

/// Reaches one instance, whatever its type. A component that lists `Instance(Handle)` in
/// `events!` gets one for every other instance.
///
/// Copies share its commands and params, so they're small.
///
/// It says how the instance was when it started. Whoever keeps it can bring it up to date, with
/// `param_changed` for each `ParamChange`, and by setting `tlm` and `running` from what the instance sends.
#[derive(Clone)]
pub struct Handle {
    /// The instance's name.
    pub name: &'static str,
    /// Its node ID.
    pub id: NodeId,
    /// What it can be told to do.
    pub commands: Arc<[CommandMeta]>,
    /// Its params, with the values they started with. It sends a `ParamChange` when one is set.
    pub params: Arc<[ParamInfo]>,
    /// Its latest telemetry. `None` until whoever keeps this has heard some. In a box, because most copies
    /// of a handle never have any.
    pub tlm: Option<Box<Msg>>,
    /// Whether it hasn't stopped.
    pub running: bool,
    check: Arc<Check>,
}

impl Handle {
    pub(super) fn new<P>(
        name: &'static str,
        id: NodeId,
        commands: Arc<[CommandMeta]>,
        params: &Params<P>,
    ) -> Self
    where
        P: ParamTable + Clone + Send + Sync + 'static,
    {
        let start = params.clone();
        let check = move |name: &str, raw: Option<&str>| {
            start.clone().change(name, raw).map(|param| param.value)
        };
        Self {
            name,
            id,
            commands,
            params: params.list().into(),
            tlm: None,
            running: true,
            check: Arc::new(check),
        }
    }

    /// Whether `message` is from this instance.
    pub fn sent<T>(&self, message: &Msg<T>) -> bool {
        message.src == self.id && message.origin.is_none()
    }

    /// Sends a command as an operator would type it, `[command, args..]`, from whoever `bus` belongs to.
    /// Doesn't wait for the instance to handle it. If it has stopped, the log says so.
    pub fn command(&self, bus: &Bus, words: &[&str]) -> Result<(), Rejected> {
        let instance = self.name;
        let [name, args @ ..] = words else {
            return Err(Rejected(format!("Missing {instance} command (try 'help')")));
        };
        let Some(meta) = self.commands.iter().find(|c| c.cli_name() == *name) else {
            let text = format!("Unknown {instance} command: {name} (try 'help')");
            return Err(Rejected(text));
        };
        let command = (meta.parse)(args)
            .map_err(|e| Rejected(format!("{e}\nUsage: {}", meta.usage(instance))))?;
        bus.send_packed(self.id, command);
        Ok(())
    }

    /// Sets one of its params, or resets it if `raw` is `None`, from whoever `bus` belongs to. Gives the
    /// new value, or says why it can't be that.
    ///
    /// Doesn't wait for the instance to do it. Once it has, it logs that and sends everyone a `ParamChange`.
    pub fn set_param(&self, bus: &Bus, name: &str, raw: Option<&str>) -> Result<Value, Rejected> {
        let value = (self.check)(name, raw)?;
        let set = ParamSet { name: name.to_string(), value: value.to_string() };
        bus.send_packed(self.id, set.pack());
        Ok(value)
    }

    /// Notes the new value in a `ParamChange` that the instance sent.
    pub fn param_changed(&mut self, change: &ParamChange) {
        // The same check as for setting it, so the value has the param's own type.
        let Ok(value) = (self.check)(&change.name, Some(&change.value)) else { return };
        let is_new = |param: &ParamInfo| param.name == change.name && param.value != value;
        if let Some(index) = self.params.iter().position(is_new) {
            // Only now does this copy get a list of its own.
            Arc::make_mut(&mut self.params)[index].value = value;
        }
    }
}
