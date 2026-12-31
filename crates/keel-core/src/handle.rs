//! Reaching other instances: how features such as params, commands, and health are built.

use std::sync::Arc;

use super::bus::{Bus, NodeId};
use super::commands::CommandMeta;
use super::error::Rejected;
use super::messages::{Contents, To};
use super::params::{ParamInfo, ParamSet};
use super::schema::Value;

/// What gets an instance's params.
pub type Ask = Box<dyn FnOnce(Vec<ParamInfo>) + Send>;

/// Checks a param's name and new value, or its reset, and gives the value it would have.
type Check = dyn Fn(&str, Option<&str>) -> Result<Value, Rejected> + Send + Sync;

/// Reaches one instance, whatever its type. A component that lists `Instance(Handle)` in
/// `events!` gets one for every other instance.
#[derive(Clone)]
pub struct Handle {
    /// The instance's name.
    pub name: &'static str,
    /// Its node ID.
    pub id: NodeId,
    /// What it can be told to do.
    pub commands: Vec<CommandMeta>,
    check: Arc<Check>,
    ask: Arc<dyn Fn(Ask) -> bool + Send + Sync>,
}

impl Handle {
    /// `check` says whether a param can be set to something. `ask` hands on a question; `false` if the
    /// instance has stopped.
    pub fn new(
        name: &'static str,
        id: NodeId,
        commands: Vec<CommandMeta>,
        check: impl Fn(&str, Option<&str>) -> Result<Value, Rejected> + Send + Sync + 'static,
        ask: impl Fn(Ask) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self { name, id, commands, check: Arc::new(check), ask: Arc::new(ask) }
    }

    /// Sends a command as an operator would type it, `[command, args..]`, from whoever `bus` belongs to.
    /// Doesn't wait for the instance to handle it.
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
        self.check_running()?;
        bus.send_packed(To::Node(self.id), command);
        Ok(())
    }

    /// Sets one of its params, or resets it if `raw` is `None`, from whoever `bus` belongs to. Gives the
    /// new value, or says why it can't be that.
    ///
    /// Doesn't wait for the instance to do it. Once it has, it logs that and sends everyone a `ParamChange`.
    pub fn set_param(&self, bus: &Bus, name: &str, raw: Option<&str>) -> Result<Value, Rejected> {
        let value = (self.check)(name, raw)?;
        self.check_running()?;
        let set = ParamSet { name: name.to_string(), value: value.to_string() };
        bus.send_packed(To::Node(self.id), set.pack());
        Ok(value)
    }

    /// Asks for its params. It calls `answer` with them between two events, so one that hangs doesn't
    /// answer. Doesn't wait for that; `false` if the instance has stopped.
    ///
    /// `answer` runs as the instance, so have it only pass them on, for example as an event.
    pub fn ask_params(&self, answer: impl FnOnce(Vec<ParamInfo>) + Send + 'static) -> bool {
        (self.ask)(Box::new(answer))
    }

    fn check_running(&self) -> Result<(), Rejected> {
        let running = self.ask_params(|_| {});
        running.then_some(()).ok_or_else(|| Rejected(format!("Module is not running: {}", self.name)))
    }
}
