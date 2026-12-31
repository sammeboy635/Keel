use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, BufWriter};
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keel_core::names::Names;
use keel_core::prelude::*;
use keel_support::mcap::McapWriter;

/// How long to hold messages before deciding whether to record, because the saver sets
/// `enabled` to its saved value just after startup.
const BEGIN_AFTER: Duration = Duration::from_millis(250);

/// The protobuf package that recorded messages are filed under.
const PACKAGE: &str = "keel";

params! {
    pub struct RecorderParams {
        enabled: bool = false => "Record when the program starts; use start and stop for now",
        flush_ms: u32 = 1000, 100..=60_000 => "Milliseconds between writes to disk; a crash loses what's since the last",
    }
}

telemetry! {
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
        Cmd(RecorderCmd) to self,
        Recorded(Msg) from Recorder.record,
        /// Time to decide whether to record.
        Begin after BEGIN_AFTER,
        /// Time to write buffered data to disk.
        Flush every RecorderParams.flush_ms ms,
    }
}

/// Records what's in `record` to MCAP files in `dir`. With `vec![subscribe::<Msg>()]`, that's every bus
/// message, log line, telemetry update, and param change:
///
/// - `/<instance>/<message>`: messages it sent, with a `ParamChange` for each param set
/// - `/<instance>/tlm`: its telemetry
/// - `/<instance>/log`: its log lines
pub struct Recorder {
    pub dir: PathBuf,
    /// Nothing else wakes it.
    pub record: Vec<Subscription>,
}

impl Component for Recorder {
    type Event = RecorderEvent;
    type Params = RecorderParams;
    type Tlm = RecorderTlm;

    async fn run(self, mut ctx: Context<Self>) {
        if self.record.is_empty() {
            log!(ctx, WARN, "Nothing to record: `record` is empty");
        }
        // The latest telemetry from each instance, so that a new file starts complete.
        let mut latest = Latest::new();
        let mut recording = None;
        // Everything so far, until it's decided whether to record it.
        let mut held = Some(Vec::new());

        while let Some(event) = ctx.next().await {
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
                        log!(ctx, WARN, "No new file: not recording");
                    }
                    Ok(())
                }
                RecorderEvent::Recorded(item) => {
                    let result = recording.as_mut().map_or(Ok(()), |r| r.write(&item, &ctx.names));
                    if let Some(held) = &mut held {
                        held.push(item.clone());
                    }
                    if item.is_tlm() {
                        latest.insert((item.src, item.origin), item);
                    }
                    result
                }
                RecorderEvent::Flush => recording.as_mut().map_or(Ok(()), |r| {
                    // Only here: an update for every record would itself be recorded, forever.
                    tlm!(ctx, records = r.records, bytes = r.mcap.bytes());
                    r.mcap.flush()
                }),
            };
            if let Err(error) = result {
                recording = None;
                failed(&ctx, error);
            }
            tlm!(ctx, recording = recording.is_some());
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
    fn open(&self, ctx: &Context<Self>, first: &[Msg]) -> Option<Recording> {
        match Recording::start(&self.dir, ctx.now(), first, &ctx.names) {
            Ok(new) => {
                log!(ctx, HI, "Recording to {}", new.path.display());
                Some(new)
            }
            Err(error) => {
                failed(ctx, error);
                None
            }
        }
    }
}

/// By who sent it, and who that was if it came through a link.
type Latest = BTreeMap<(NodeId, Option<NodeId>), Msg>;

/// Copies of the latest telemetry with the current time.
fn sent_now(ctx: &Context<Recorder>, latest: &Latest) -> Vec<Msg> {
    let at = ctx.now();
    let copy = |item: &Msg| Msg { at, ..item.clone() };
    latest.values().map(copy).collect()
}

fn close(ctx: &Context<Recorder>, recording: Option<Recording>) {
    if let Some(Err(error)) = recording.map(|r| r.finish(ctx)) {
        failed(ctx, error);
    }
}

fn failed(ctx: &Context<Recorder>, error: io::Error) {
    log!(ctx, WARN, "Recording failed: {error}");
}

/// One open file.
struct Recording {
    path: PathBuf,
    mcap: McapWriter<BufWriter<File>>,
    /// Unix time when the system's clock read zero.
    epoch: Duration,
    records: u64,
}

impl Recording {
    fn start(dir: &PathBuf, now: Duration, first: &[Msg], names: &Names) -> io::Result<Self> {
        let unix = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        fs::create_dir_all(dir)?;
        let path = dir.join(format!("{}.mcap", unix.as_millis()));
        let file = File::create_new(&path)?;
        let mut new = Self {
            path,
            mcap: McapWriter::new(BufWriter::new(file))?,
            epoch: unix.saturating_sub(now),
            records: 0,
        };
        for item in first {
            new.write(item, names)?;
        }
        Ok(new)
    }

    fn write(&mut self, item: &Msg, names: &Names) -> io::Result<()> {
        self.records += 1;
        self.mcap.write(
            &item.topic(&names.sender(item)),
            &format!("{PACKAGE}.{}", item.schema.name),
            || item.schema.descriptor_set(PACKAGE),
            (self.epoch + item.at).as_nanos() as u64,
            &item.payload,
        )
    }

    fn finish(self, ctx: &Context<Recorder>) -> io::Result<()> {
        self.mcap.finish()?;
        log!(ctx, HI, "Saved {} ({} records)", self.path.display(), self.records);
        Ok(())
    }
}
