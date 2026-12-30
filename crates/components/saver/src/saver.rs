use std::collections::BTreeMap;
use std::io;

use keel_core::params::ParamChange;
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
    }
}

events! {
    pub enum SaverEvent {
        Cmd(SaverCmd),
        /// A component started: give it back its saved values.
        Instance(Handle),
        /// Someone's param was set. From the log, because that still works during shutdown.
        Changed(Msg<ParamChange>) from log,
    }
}

/// Keeps params across restarts, as text with a line such as `imu.baud = 115200` for each one that was
/// ever set. With `store: PathBuf::from("params.txt")`, that's where the text goes.
///
/// The log's on/off switches aren't saved, so a restart always brings the console back.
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
        let mut instances = Vec::new();

        while let Some(event) = ctx.next().await {
            match event {
                SaverEvent::Instance(handle) => {
                    restore(&handle, &values);
                    instances.push(handle.name);
                    continue;
                }
                SaverEvent::Changed(change) => {
                    if !instances.contains(&change.source) {
                        continue;
                    }
                    let path = format!("{}.{}", change.source, change.name);
                    let value = change.contents.value;
                    // Restored values come back here too, and are already saved.
                    if values.get(&path) == Some(&value) {
                        continue;
                    }
                    values.insert(path, value);
                }
                SaverEvent::Cmd(SaverCmd::Clear) => values.clear(),
            }
            match self.store.save(&write(&values)) {
                Ok(()) => tlm!(ctx, saved = values.len() as u32),
                Err(error) => log!(ctx, WARN, "Can't save params: {error}"),
            }
        }
    }
}

/// Sets the instance's params to their saved values.
fn restore(handle: &Handle, values: &Values) {
    for (path, value) in values {
        let Some((instance, name)) = path.split_once('.') else {
            continue;
        };
        if instance != handle.name {
            continue;
        }
        let (name, value) = (name.to_string(), value.clone());
        handle.call(move |host| {
            if let Err(error) = host.set_param(&name, Some(&value)) {
                log!(host, WARN, "Saved {name} = {value} not used: {error}");
            }
        });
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
