use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use keel_core::params::ParamChange;
use keel_core::prelude::*;

tlm! {
    pub struct SaverTlm {
        saved: u32 => "Param values in the file",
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
        /// Something was sent: if it's a `ParamChange`, save it.
        Recorded(Recorded),
    }
}

/// Keeps params across restarts, in a text file with a line such as
/// `imu.baud = 115200` for each one that was ever set.
///
/// The log's on/off switches aren't saved, so a restart always brings the console back.
pub struct Saver {
    pub path: PathBuf,
}

/// Values by `<instance>.<param>`.
type Values = BTreeMap<String, String>;

impl Component for Saver {
    type Event = SaverEvent;
    type Params = ();
    type Tlm = SaverTlm;

    fn run(self, rx: Inbox<Self>, mut ctx: Context<Self>) {
        let mut values = match load(&self.path) {
            Ok(values) => values,
            Err(error) => {
                // Stops here, because saving would replace a file that may still be good.
                let text = format!("Can't read {}, so not saving: {error}", self.path.display());
                return ctx.log.write(Severity::WARN, text);
            }
        };
        ctx.tlm.update(|t| t.saved = values.len() as u32);
        let mut instances = Vec::new();

        for event in rx {
            match event {
                SaverEvent::Instance(handle) => {
                    restore(&handle, &values);
                    instances.push(handle.name);
                    continue;
                }
                SaverEvent::Recorded(item) => {
                    if item.to != To::Param || !instances.contains(&item.source) {
                        continue;
                    }
                    let Ok(ParamChange { name, value }) = ParamChange::decode(&item.payload) else {
                        continue;
                    };
                    let path = format!("{}.{name}", item.source);
                    // Restored values come back here too, and are already in the file.
                    if values.get(&path) == Some(&value) {
                        continue;
                    }
                    values.insert(path, value);
                }
                SaverEvent::Cmd(SaverCmd::Clear) => values.clear(),
            }
            match save(&self.path, &values) {
                Ok(()) => ctx.tlm.update(|t| t.saved = values.len() as u32),
                Err(error) => {
                    let text = format!("Can't save to {}: {error}", self.path.display());
                    ctx.log.write(Severity::WARN, text);
                }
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
                let text = format!("Saved {name} = {value} not used: {error}");
                host.log.write(Severity::WARN, text);
            }
        });
    }
}

fn load(path: &Path) -> io::Result<Values> {
    let text = match fs::read_to_string(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        result => result?,
    };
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

/// Writes a new file and then swaps it in, so a power loss leaves either the old or the new.
fn save(path: &Path, values: &Values) -> io::Result<()> {
    let new = path.with_extension("new");
    let mut file = File::create(&new)?;
    for (path, value) in values {
        writeln!(file, "{path} = {value}")?;
    }
    file.sync_all()?;
    fs::rename(new, path)
}
