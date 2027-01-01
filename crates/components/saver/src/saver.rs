use std::collections::BTreeMap;
use std::io;

use keel_core::hub::InstanceStarted;
use keel_core::params::{ParamChange, ParamInfo};
use keel_core::prelude::*;

use crate::store::Store;

telemetry! {
    pub struct SaverTlm {
        saved: u32 => "Param values that are saved",
    }
}

commands! {
    pub enum SaverCmd {
        1 Clear => "Forget every saved value; running values stay until restart",
        2 Show => "List every saved value",
    }
}

events! {
    pub enum SaverEvent {
        Cmd(SaverCmd) to self,
        /// A component started: give it back its saved values.
        Started(InstanceStarted) from bus,
        /// Someone's param was set. `from all` still works during shutdown.
        Changed(Msg<ParamChange>) from all,
    }
}

/// Keeps params across restarts, as text with a line such as `imu.baud = 115200` for each one that
/// isn't as it starts in the code. With `store: PathBuf::from("params.txt")`, that's where the text goes.
///
/// A saved value always wins over the code's, until `param reset` forgets it.
pub struct Saver<S> {
    pub store: S,
}

/// Values by `<instance>.<param>`.
type Values = BTreeMap<String, String>;

impl<S: Store> Component for Saver<S> {
    type Event = SaverEvent;
    type Params = ();
    type Tlm = SaverTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let mut values = match self.store.load().and_then(|text| read(&text)) {
            Ok(values) => values,
            Err(error) => {
                // Stops here, because saving would replace values that may still be good.
                return log!(ctx, WARN, "Can't read the saved params, so not saving: {error}");
            }
        };
        tlm!(ctx, saved = values.len() as u32);
        // Those that started before this.
        for handle in ctx.handles.iter() {
            restore(handle, &values, &ctx);
        }

        while let Some(event) = ctx.next().await {
            match event {
                SaverEvent::Started(InstanceStarted { id }) => {
                    let Some(handle) = ctx.handles.get(id) else { continue };
                    restore(handle, &values, &ctx);
                    continue;
                }
                SaverEvent::Changed(change) => {
                    // One sent to a single node only answers its `ParamAsk`.
                    if change.dst != ALL_NODES {
                        continue;
                    }
                    let Some(handle) = ctx.handles.param_changed(&change) else { continue };
                    let is_start = |param: &ParamInfo| {
                        param.name == change.name && param.value == param.default
                    };
                    let back_to_start = handle.params.iter().any(is_start);
                    let path = format!("{}.{}", handle.name, change.name);
                    let value = (!back_to_start).then_some(change.contents.value);
                    // Restored values come back here too, and are already saved.
                    if values.get(&path) == value.as_ref() {
                        continue;
                    }
                    match value {
                        Some(value) => values.insert(path, value),
                        None => values.remove(&path),
                    };
                }
                SaverEvent::Cmd(SaverCmd::Clear) => values.clear(),
                SaverEvent::Cmd(SaverCmd::Show) => {
                    if values.is_empty() {
                        log!(ctx, HI, "Nothing is saved");
                    }
                    for (path, value) in &values {
                        log!(ctx, HI, "{path} = {value}");
                    }
                    continue;
                }
            }
            match self.store.save(&write(&values)) {
                Ok(()) => tlm!(ctx, saved = values.len() as u32),
                Err(error) => log!(ctx, WARN, "Can't save params: {error}"),
            }
        }
    }
}

/// Sets the instance's params to their saved values.
fn restore<S: Store>(handle: &Handle, values: &Values, ctx: &Context<Saver<S>>) {
    for (path, value) in values {
        let Some((instance, name)) = path.split_once('.') else {
            continue;
        };
        if instance != handle.name {
            continue;
        }
        if let Err(error) = handle.set_param(&ctx.bus, name, Some(value)) {
            log!(ctx, WARN, "Saved {path} = {value} not used: {error}");
        }
    }
}

/// Reads the lines that `write` makes.
fn read(text: &str) -> io::Result<Values> {
    let lines = text.lines().filter(|line| !line.trim().is_empty());
    lines
        .map(|line| {
            let (path, value) = line
                .split_once('=')
                .ok_or_else(|| io::Error::other(format!("not `name = value`: {line}")))?;
            Ok((path.trim().to_string(), value.trim().to_string()))
        })
        .collect()
}

fn write(values: &Values) -> String {
    values.iter().map(|(path, value)| format!("{path} = {value}\n")).collect()
}
