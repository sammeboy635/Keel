//! Reaching other instances: how features such as params, commands, and health are built.

use std::sync::Arc;

use super::bus::{NodeId, Port, ALL_NODES};
use super::commands::CommandMeta;
use super::error::Rejected;
use super::log::{log, Emitter};
use super::messages::{Contents, To};
use super::params::{unknown, ParamChange, ParamTable};
use super::schema::Value;

/// Something to run as an instance, between its events.
pub type Call = Box<dyn FnOnce(&mut Host) + Send>;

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
    call: Arc<dyn Fn(Call) -> bool + Send + Sync>,
}

impl Handle {
    /// Reaches the instance that `call` hands work to; `call` returns `false` if it has stopped.
    pub fn new(
        name: &'static str,
        id: NodeId,
        commands: Vec<CommandMeta>,
        call: impl Fn(Call) -> bool + Send + Sync + 'static,
    ) -> Self {
        Self { name, id, commands, call: Arc::new(call) }
    }

    /// Sends a command as an operator would type it, `[command, args..]`, from whoever `bus` belongs to.
    /// Doesn't wait for the instance to handle it.
    pub fn command(&self, bus: &Port, words: &[&str]) -> Result<(), Rejected> {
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
        // Asks it to do nothing, which tells whether it's still there.
        if !self.call(|_| {}) {
            return Err(Rejected(format!("Module is not running: {instance}")));
        }
        bus.send_packed(self.id, command);
        Ok(())
    }

    /// Runs `f` as the instance, between its events. Doesn't wait for it;
    /// `false` if the instance has stopped.
    ///
    /// To get an answer, have `f` send it on a channel. A component shouldn't block on that:
    /// if two waited for each other, both would hang.
    pub fn call(&self, f: impl FnOnce(&mut Host) + Send + 'static) -> bool {
        (self.call)(Box::new(f))
    }
}

/// The instance that a `Call` is running on.
pub struct Host<'a> {
    /// Its params. To change one, use `set_param`, which also tells everyone.
    pub params: &'a mut dyn ParamTable,
    /// Its log.
    pub log: &'a Emitter,
    /// Params set so far, for telling the component.
    pub(super) set: &'a mut Vec<&'static str>,
}

impl Host<'_> {
    /// Sets a param, or resets it if `raw` is `None`, and tells everyone: the operator with a
    /// log line, and the other components with a `ParamChange`. Returns its new value.
    pub fn set_param(&mut self, name: &str, raw: Option<&str>) -> Result<Value, Rejected> {
        self.params.set(name, raw)?;
        let param = self.params.list().into_iter().find(|p| p.name == name);
        let param = param.ok_or_else(|| unknown(name))?;
        log!(self, HI, "{name} = {}", param.value);

        let change = ParamChange { name: name.to_string(), value: param.value.to_string() };
        self.log.send(self.log.now(), To::Node(ALL_NODES), change.pack());

        self.set.push(param.name);
        Ok(param.value)
    }
}
