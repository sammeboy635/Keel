use std::fmt::Write as _;
use std::io;
use std::net::TcpStream;
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::Duration;

use keel_console::{ConsoleAnswer, Typed, Typist, BUILT_IN};
use keel_core::commands::CommandMeta;
use keel_core::params::{ParamAsk, ParamChange};
use keel_core::prelude::*;
use keel_support::history::History;
use keel_support::instances::Instances;
use keel_support::latest::LatestTlm;

use crate::http::{content_type, listen, respond, stream_events, Request};

/// How often to accept connections and send browsers what's new.
const PERIOD: Duration = Duration::from_millis(50);
/// Updates a browser can fall behind by before it's disconnected. It then reconnects.
const BACKLOG: usize = 100;
/// Log lines and bus messages kept for browsers that connect later.
const KEEP: usize = 1000;

telemetry! {
    pub struct WebTlm {
        viewers: u32 => "Browsers showing live data",
    }
}

commands! {
    pub enum WebCmd {
        1 Address => "Show where to open the page",
    }
}

events! {
    pub enum WebEvent {
        Cmd(WebCmd) to self,
        Instance(Handle),
        Recorded(Msg) from all,
        /// Someone typed a line for the console on the page.
        Typed(Typed),
        Answered(ConsoleAnswer) to self,
        /// A browser wants updates.
        Viewer(SyncSender<String>),
        /// Time to accept connections and send what's new.
        Tick every PERIOD,
    }
}

/// Serves web pages to browsers on this computer, with live data and control of every
/// instance. Besides `pages`, it answers:
///
/// - `GET /events`: a stream of JSON updates for the browser's `EventSource`. The first has
///   everything so far, and the rest have only what's new.
/// - `POST /console`: a line to run as if typed in the terminal. The status says whether it
///   worked.
pub struct Web {
    /// 0 picks a free one.
    pub port: u16,
    /// Path and content, such as `("/", include_str!("../web/index.html"))`.
    pub pages: &'static [(&'static str, &'static str)],
    /// The console that runs those lines.
    pub console: NodeId,
}

impl Component for Web {
    type Event = WebEvent;
    type Params = ();
    type Tlm = WebTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let (listener, port) = match listen(self.port) {
            Ok(listening) => listening,
            Err(error) => {
                return log!(ctx, WARN, "No web page: can't use port {}: {error}", self.port);
            }
        };
        let address = format!("Web page at http://127.0.0.1:{port}");
        log!(ctx, HI, "{address}");

        let mut typist = Typist::new(self.console);
        let mut feed = Feed::new();
        feed.add_instance(ctx.handle());
        send!(ctx, ALL_NODES, ParamAsk {});
        let mut viewers: Vec<SyncSender<String>> = Vec::new();

        while let Some(event) = ctx.next().await {
            match event {
                WebEvent::Cmd(WebCmd::Address) => log!(ctx, HI, "{address}"),
                WebEvent::Instance(handle) => feed.add_instance(handle),
                WebEvent::Recorded(item) => {
                    if let Some(change) = item.open::<ParamChange>() {
                        feed.instances.param_changed(&change);
                        feed.changed.push(change.source.to_string());
                    }
                    // The page shows those itself, where the line was typed.
                    if item.schema != ConsoleAnswer::SCHEMA {
                        feed.add(item);
                    }
                }
                WebEvent::Typed(typed) => typist.send(typed, &ctx.bus),
                WebEvent::Answered(answer) => typist.answered(answer),
                WebEvent::Viewer(viewer) => {
                    // The others get what's new first, so that this one doesn't get it twice.
                    feed.send_news(&mut viewers);
                    if viewer.try_send(feed.update(true)).is_ok() {
                        viewers.push(viewer);
                    }
                }
                WebEvent::Tick => {
                    // Each connection gets a thread, so a slow browser holds up nothing else.
                    while let Ok((stream, _)) = listener.accept() {
                        let web = ctx.address();
                        // An error only means that the browser went away.
                        thread::spawn(move || serve(&stream, port, self.pages, &web));
                    }
                    feed.send_news(&mut viewers);
                    tlm!(ctx, viewers = viewers.len() as u32);
                }
            }
        }
    }
}

/// Answers one request. For `/events`, that lasts until the browser or the component stops.
fn serve(
    stream: &TcpStream,
    port: u16,
    pages: &[(&str, &str)],
    web: &Address<WebEvent>,
) -> io::Result<()> {
    let request = Request::read(stream)?;
    let text = |status, body: &str| respond(stream, status, "text/plain", body);
    if !request.is_trusted(port) {
        return text("403 Forbidden", "Only for the page on this computer");
    }
    match (request.method.as_str(), request.path.as_str()) {
        ("POST", "/console") => {
            let give = |typed| {
                web.send(WebEvent::Typed(typed));
            };
            match keel_console::run(request.body.trim(), give) {
                Ok(answer) => text("200 OK", &answer),
                Err(error) => text("400 Bad Request", &error.to_string()),
            }
        }
        ("GET", "/events") => {
            let (viewer, updates) = mpsc::sync_channel(BACKLOG);
            web.send(WebEvent::Viewer(viewer));
            stream_events(stream, updates)
        }
        ("GET", path) => match pages.iter().find(|(p, _)| *p == path) {
            Some((_, body)) => respond(stream, "200 OK", content_type(path), body),
            None => text("404 Not Found", "No such page"),
        },
        _ => text("405 Method Not Allowed", "Can't do that here"),
    }
}

/// What the browsers show.
struct Feed {
    instances: Instances,
    /// The names of those that are new or had a param set, since the browsers were last sent anything.
    changed: Vec<String>,
    tlm: LatestTlm,
    /// How many of those were already sent.
    tlm_sent: u64,
    /// Log lines and bus messages, for browsers that connect later too.
    log: History,
    log_sent: u64,
}

impl Feed {
    fn new() -> Self {
        Self {
            instances: Instances::default(),
            changed: Vec::new(),
            tlm: LatestTlm::default(),
            tlm_sent: 0,
            log: History::new(KEEP),
            log_sent: 0,
        }
    }

    fn add_instance(&mut self, handle: Handle) {
        self.changed.push(handle.name.to_string());
        self.instances.add(handle);
    }

    fn add(&mut self, item: Msg) {
        if item.is_tlm() {
            self.tlm.add(item);
        } else {
            self.log.add(item);
        }
    }

    /// Sends what was added since the last call, if anything. Drops viewers that are gone or
    /// too far behind.
    fn send_news(&mut self, viewers: &mut Vec<SyncSender<String>>) {
        let sent = (self.tlm_sent, self.log_sent) == (self.tlm.added(), self.log.added());
        if sent && self.changed.is_empty() {
            return;
        }
        let update = self.update(false);
        viewers.retain(|viewer| viewer.try_send(update.clone()).is_ok());
        self.changed.clear();
        self.tlm_sent = self.tlm.added();
        self.log_sent = self.log.added();
    }

    /// Everything or only what's new, as JSON. `built_in` lists the console's own commands.
    /// If it's there, the page starts over with this update. `skipped` is how many log lines
    /// came too fast to send.
    fn update(&self, all: bool) -> String {
        let is_changed = |handle: &Handle| self.changed.iter().any(|name| name == handle.name);
        let instances = self.instances.iter().filter(|handle| all || is_changed(handle));
        let instances = list(instances.map(instance_json));
        let tlm = self.tlm.since(if all { 0 } else { self.tlm_sent });
        let tlm = list(tlm.filter_map(tlm_json));
        let first = if all { 0 } else { self.log_sent };
        let kept = self.log.since(first).count() as u64;
        let skipped = if all { 0 } else { self.log.added() - first - kept };
        let log = list(self.log.since(first).map(|item| self.line_json(item)));
        let built_in = match all {
            true => list(BUILT_IN.iter().map(|(usage, _)| quote(usage))),
            false => "null".to_string(),
        };
        format!(
            r#"{{"built_in":{built_in},"instances":{instances},"tlm":{tlm},"log":{log},"skipped":{skipped}}}"#
        )
    }

    /// Bus messages have the severity `MSG`.
    fn line_json(&self, item: &Msg) -> String {
        let (severity, text) = match item.decode::<LogPacket>() {
            Some(line) => (line.severity.name(), line.message),
            None => {
                let (to, name) = (self.instances.node_name(item.dst), item.schema.name);
                let fields = item.schema.format(&item.payload);
                ("MSG", format!("-> {to} {name}  {fields}"))
            }
        };
        let (name, at, severity, text) =
            (quote(&item.source), item.at.as_micros(), quote(severity), quote(&text));
        format!(r#"{{"name":{name},"at_us":{at},"severity":{severity},"text":{text}}}"#)
    }
}

fn instance_json(instance: &Handle) -> String {
    let commands = list(instance.commands.iter().map(command_json));
    let params = list(instance.params.iter().map(|p| {
        object(&[
            ("name", p.name),
            ("value", &p.value.to_string()),
            ("default", &p.default.to_string()),
            ("range", &p.range),
            ("doc", p.doc),
        ])
    }));
    let name = quote(instance.name);
    format!(r#"{{"name":{name},"commands":{commands},"params":{params}}}"#)
}

fn command_json(command: &CommandMeta) -> String {
    let args = command.schema.fields.iter();
    let args = args.map(|a| object(&[("name", a.name), ("type", a.ty.name()), ("default", a.default)]));
    let args = list(args);
    let (name, doc) = (quote(&command.cli_name()), quote(command.doc));
    format!(r#"{{"name":{name},"doc":{doc},"args":{args}}}"#)
}

fn tlm_json(item: &Msg) -> Option<String> {
    let values = item.schema.decode(&item.payload).ok()?;
    let fields = item.schema.fields.iter().zip(values);
    let fields = list(fields.map(|(field, value)| {
        object(&[("name", field.name), ("value", &value.to_string()), ("doc", field.doc)])
    }));
    let (name, at) = (quote(&item.source), item.at.as_micros());
    Some(format!(r#"{{"name":{name},"at_us":{at},"fields":{fields}}}"#))
}

/// A JSON object. Values are always text, because JavaScript numbers can't hold every `u64`.
fn object(fields: &[(&str, &str)]) -> String {
    let fields = fields.iter().map(|(name, value)| format!("{}:{}", quote(name), quote(value)));
    format!("{{{}}}", fields.collect::<Vec<_>>().join(","))
}

fn list(items: impl Iterator<Item = String>) -> String {
    format!("[{}]", items.collect::<Vec<_>>().join(","))
}

/// A JSON string.
fn quote(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use keel_core::messages::Packed;

    #[test]
    fn times_are_sent_in_microseconds() {
        let item = Msg {
            at: Duration::from_millis(1_500),
            source: "a".into(),
            src: 1,
            dst: ALL_NODES,
            contents: Packed { schema: LogPacket::SCHEMA, payload: Vec::new() },
        };
        let line = Feed::new().line_json(&item);
        assert!(line.contains(r#""at_us":1500000,"#), "{line}");
        let tlm = tlm_json(&item).unwrap();
        assert!(tlm.contains(r#""at_us":1500000,"#), "{tlm}");
    }
}
