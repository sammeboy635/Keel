use std::fs::{self, File};
use std::io::{self, BufWriter};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keel_core::prelude::*;
use crate::mcap::McapWriter;

/// How long to hold messages before deciding whether to record, because the saver sets
/// `enabled` to its saved value just after startup.
const BEGIN_AFTER: Duration = Duration::from_millis(250);

/// The protobuf package that recorded messages are filed under.
const PACKAGE: &str = "keel_demo";

params! {
    pub struct RecorderParams {
        enabled: bool = false => "Record when the program starts; use start and stop for now",
    }
}

tlm! {
    pub struct RecorderTlm {
        recording: bool, HI "Recording: {recording}" => "Writing to a file",
        records: u64 => "Messages, log lines, and telemetry updates in this file",
        bytes: u64 => "Size of this file",
    }
}

commands! {
    pub enum RecorderCmd {
        1 Start => "Start recording to a new file",
        2 Stop => "Finish the file",
        3 NewFile => "Finish the file and continue in a new one",
    }
}

events! {
    pub enum RecorderEvent {
        Cmd(RecorderCmd),
        Recorded(Recorded),
        /// Time to decide whether to record.
        Begin,
        /// Time to write buffered data to disk.
        Flush,
    }
}

/// Records every bus message, log line, telemetry update, and param change to MCAP files in
/// `dir`:
///
/// - `/<instance>/<message>`: messages it sent
/// - `/<instance>/tlm`: its telemetry
/// - `/<instance>/param`: each param set
/// - `/log`: every log line
pub struct Recorder {
    pub dir: PathBuf,
}

impl Component for Recorder {
    type Event = RecorderEvent;
    type Params = RecorderParams;
    type Tlm = RecorderTlm;

    fn run(self, rx: Inbox<Self>, mut ctx: Context<Self>) {
        let flush = ctx.timer(|| RecorderEvent::Flush);
        flush.start(Duration::from_secs(1));
        // The last telemetry from each instance, so that a new file starts complete.
        let mut latest: Vec<Recorded> = Vec::new();
        let mut recording = None;
        let begin = ctx.timer(|| RecorderEvent::Begin);
        begin.start_once(BEGIN_AFTER);
        // Everything so far, until it's decided whether to record it.
        let mut held = Some(Vec::new());

        for event in rx {
            let result = match event {
                RecorderEvent::Begin => {
                    if let Some(held) = held.take().filter(|_| ctx.params().enabled) {
                        recording = self.open(&ctx, &held);
                    }
                    Ok(())
                }
                RecorderEvent::Cmd(RecorderCmd::Start) => {
                    if recording.is_none() {
                        let first = held.take().unwrap_or_else(|| sent_now(&ctx, &latest));
                        recording = self.open(&ctx, &first);
                    }
                    Ok(())
                }
                RecorderEvent::Cmd(RecorderCmd::Stop) => {
                    held = None;
                    close(&ctx, recording.take());
                    Ok(())
                }
                RecorderEvent::Cmd(RecorderCmd::NewFile) => {
                    if recording.is_some() {
                        close(&ctx, recording.take());
                        recording = self.open(&ctx, &sent_now(&ctx, &latest));
                    } else {
                        ctx.log.write(Severity::WARN, "No new file: not recording");
                    }
                    Ok(())
                }
                RecorderEvent::Recorded(item) => {
                    let result = recording.as_mut().map_or(Ok(()), |r| r.write(&item));
                    if let Some(held) = &mut held {
                        held.push(item.clone());
                    }
                    if item.to == To::Tlm {
                        latest.retain(|old| old.source != item.source);
                        latest.push(item);
                    }
                    result
                }
                RecorderEvent::Flush => recording.as_mut().map_or(Ok(()), |r| {
                    // Only here: an update for every record would itself be recorded, forever.
                    ctx.tlm.update(|t| {
                        t.records = r.records;
                        t.bytes = r.mcap.bytes();
                    });
                    r.mcap.flush()
                }),
            };
            if let Err(error) = result {
                recording = None;
                failed(&ctx, error);
            }
            if ctx.tlm.recording != recording.is_some() {
                ctx.tlm.update(|t| t.recording = recording.is_some());
            }
        }
        // Shut down before it was decided.
        if let Some(held) = held.filter(|_| ctx.params().enabled) {
            recording = self.open(&ctx, &held);
        }
        close(&ctx, recording);
    }
}

impl Recorder {
    /// Starts a new file with `first` in it; `None` if that failed.
    fn open(&self, ctx: &Context<Self>, first: &[Recorded]) -> Option<Recording> {
        match Recording::start(&self.dir, ctx.now_us(), first) {
            Ok(new) => {
                ctx.log.write(Severity::HI, format!("Recording to {}", new.path.display()));
                Some(new)
            }
            Err(error) => {
                failed(ctx, error);
                None
            }
        }
    }
}

/// Copies of `items` with the current time.
fn sent_now(ctx: &Context<Recorder>, items: &[Recorded]) -> Vec<Recorded> {
    let at_us = ctx.now_us();
    let copy = |item: &Recorded| Recorded { at_us, ..item.clone() };
    items.iter().map(copy).collect()
}

fn close(ctx: &Context<Recorder>, recording: Option<Recording>) {
    if let Some(Err(error)) = recording.map(|r| r.finish(ctx)) {
        failed(ctx, error);
    }
}

fn failed(ctx: &Context<Recorder>, error: io::Error) {
    ctx.log.write(Severity::WARN, format!("Recording failed: {error}"));
}

/// One open file.
struct Recording {
    path: PathBuf,
    mcap: McapWriter<BufWriter<File>>,
    /// Unix time when the system's clock read zero.
    epoch_us: u64,
    records: u64,
}

impl Recording {
    fn start(dir: &PathBuf, now_us: Micros, first: &[Recorded]) -> io::Result<Self> {
        let unix = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("{}.mcap", unix.as_millis()));
        let file = File::create_new(&path)?;
        let mut new = Self {
            path,
            mcap: McapWriter::new(BufWriter::new(file))?,
            epoch_us: (unix.as_micros() as u64).saturating_sub(now_us.as_micros()),
            records: 0,
        };
        for item in first {
            new.write(item)?;
        }
        Ok(new)
    }

    fn write(&mut self, item: &Recorded) -> io::Result<()> {
        self.records += 1;
        self.mcap.write(
            &item.topic(),
            &format!("{PACKAGE}.{}", item.schema.name),
            || item.schema.descriptor_set(PACKAGE),
            (self.epoch_us + item.at_us.as_micros()) * 1000,
            &item.payload,
        )
    }

    fn finish(self, ctx: &Context<Recorder>) -> io::Result<()> {
        self.mcap.finish()?;
        let text = format!("Saved {} ({} records)", self.path.display(), self.records);
        ctx.log.write(Severity::HI, text);
        Ok(())
    }
}
