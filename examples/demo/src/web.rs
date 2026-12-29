use std::fmt::Write as _;
use std::io;
use std::net::TcpStream;
use std::sync::mpsc::{self, SyncSender};
use std::thread;
use std::time::Duration;

use crate::console::{self, ConsoleEvent, BUILT_IN};
use keel_core::commands::CommandMeta;
use keel_core::params::ParamInfo;
use keel_core::prelude::*;
use crate::history::History;
use crate::http::{content_type, listen, respond, stream_events, Request};

/// How often to accept connections and send browsers what's new.
const PERIOD: Duration = Duration::from_millis(50);
/// Updates a browser can fall behind by before it's disconnected. It then reconnects.
const BACKLOG: usize = 100;

tlm! {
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
        Cmd(WebCmd),
        Instance(Handle),
        Recorded(Recorded),
        /// An instance's params, when it starts and whenever one is set.
        Params((&'static str, Vec<ParamInfo>)),
        /// A browser wants updates.
        Viewer(SyncSender<String>),
        /// Time to accept connections and send what's new.
        Tick,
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
    pub console: Address<ConsoleEvent>,
}

impl Component for Web {
    type Event = WebEvent;
    type Params = ();
    type Tlm = WebTlm;

    fn run(self, rx: Inbox<Self>, mut ctx: Context<Self>) {
        let (listener, port) = match listen(self.port) {
            Ok(listening) => listening,
            Err(error) => {
                let text = format!("No web page: can't use port {}: {error}", self.port);
                return ctx.log.write(Severity::WARN, text);
            }
        };
        let address = format!("Web page at http://127.0.0.1:{port}");
        ctx.log.write(Severity::HI, address.as_str());

        let tick = ctx.timer(|| WebEvent::Tick);
        tick.every(PERIOD);
        let mut feed = Feed::default();
        feed.add_instance(ctx.handle(), &ctx);
        let mut viewers: Vec<SyncSender<String>> = Vec::new();

        for event in rx {
            match event {
                WebEvent::Cmd(WebCmd::Address) => ctx.log.write(Severity::HI, address.as_str()),
                WebEvent::Instance(handle) => feed.add_instance(handle, &ctx),
                WebEvent::Params((name, params)) => {
                    if let Some(instance) = feed.find(name) {
                        instance.params = params;
                        instance.new = true;
                    }
                }
                WebEvent::Recorded(item) => {
                    if item.to == To::Param {
                        if let Some(instance) = feed.find(item.source) {
                            ask_params(&instance.handle, &ctx);
                        }
                    }
                    feed.add(item);
                }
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
                        let (web, console) = (ctx.address(), self.console.clone());
                        // An error only means that the browser went away.
                        thread::spawn(move || serve(&stream, port, self.pages, &web, &console));
                    }
                    feed.send_news(&mut viewers);
                    // Only when it changes: this update comes back as a `Recorded`.
                    let count = viewers.len() as u32;
                    if ctx.tlm.viewers != count {
                        ctx.tlm.update(|t| t.viewers = count);
                    }
                }
            }
        }
    }
}

/// Has the instance send its params, as an event.
fn ask_params(handle: &Handle, ctx: &Context<Web>) {
    let (name, web) = (handle.name, ctx.address());
    handle.call(move |host| {
        web.send(WebEvent::Params((name, host.params.list())));
    });
}

/// Answers one request. For `/events`, that lasts until the browser or the component stops.
fn serve(
    stream: &TcpStream,
    port: u16,
    pages: &[(&str, &str)],
    web: &Address<WebEvent>,
    console: &Address<ConsoleEvent>,
) -> io::Result<()> {
    let request = Request::read(stream)?;
    let text = |status, body: &str| respond(stream, status, "text/plain", body);
    if !request.is_trusted(port) {
        return text("403 Forbidden", "Only for the page on this computer");
    }
    match (request.method.as_str(), request.path.as_str()) {
        ("POST", "/console") => {
            match console::run(console, request.body.trim()) {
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
#[derive(Default)]
struct Feed {
    instances: Vec<Instance>,
    /// The last telemetry from each instance, and whether it's new.
    tlm: Vec<(Recorded, bool)>,
    /// Log lines and bus messages, for browsers that connect later too.
    log: History,
    /// How many of those were already sent.
    sent: u64,
}

/// What can be done with an instance.
struct Instance {
    handle: Handle,
    params: Vec<ParamInfo>,
    new: bool,
}

impl Feed {
    fn add_instance(&mut self, handle: Handle, ctx: &Context<Web>) {
        ask_params(&handle, ctx);
        self.instances.push(Instance { handle, params: Vec::new(), new: true });
    }

    fn find(&mut self, name: &str) -> Option<&mut Instance> {
        self.instances.iter_mut().find(|i| i.handle.name == name)
    }

    fn add(&mut self, item: Recorded) {
        match item.to {
            To::Tlm => match self.tlm.iter_mut().find(|(t, _)| t.source == item.source) {
                Some(old) => *old = (item, true),
                None => self.tlm.push((item, true)),
            },
            To::Log | To::Node(_) => self.log.add(item),
            To::Param => {}
        }
    }

    /// Sends what was added since the last call, if anything. Drops viewers that are gone or
    /// too far behind.
    fn send_news(&mut self, viewers: &mut Vec<SyncSender<String>>) {
        let changed = self.instances.iter().any(|i| i.new) || self.tlm.iter().any(|(_, new)| *new);
        if !changed && self.sent == self.log.added() {
            return;
        }
        let update = self.update(false);
        viewers.retain(|viewer| viewer.try_send(update.clone()).is_ok());
        self.instances.iter_mut().for_each(|i| i.new = false);
        self.tlm.iter_mut().for_each(|(_, new)| *new = false);
        self.sent = self.log.added();
    }

    /// Everything or only what's new, as JSON. `built_in` lists the console's own commands.
    /// If it's there, the page starts over with this update. `skipped` is how many log lines
    /// came too fast to send.
    fn update(&self, all: bool) -> String {
        let instances = self.instances.iter().filter(|i| all || i.new);
        let instances = list(instances.map(Instance::json));
        let tlm = self.tlm.iter().filter(|(_, new)| all || *new);
        let tlm = list(tlm.filter_map(|(item, _)| tlm_json(item)));
        let first = if all { 0 } else { self.sent };
        let kept = self.log.since(first).count() as u64;
        let skipped = if all { 0 } else { self.log.added() - first - kept };
        let log = list(self.log.since(first).filter_map(|item| self.line_json(item)));
        let built_in = match all {
            true => list(BUILT_IN.iter().map(|(usage, _)| quote(usage))),
            false => "null".to_string(),
        };
        format!(
            r#"{{"built_in":{built_in},"instances":{instances},"tlm":{tlm},"log":{log},"skipped":{skipped}}}"#
        )
    }

    /// Bus messages have the severity `MSG`.
    fn line_json(&self, item: &Recorded) -> Option<String> {
        let (severity, text) = match item.to {
            To::Node(id) => {
                let (to, name) = (self.node(id), item.schema.name);
                let fields = item.schema.format(&item.payload);
                ("MSG", format!("-> {to} {name}  {fields}"))
            }
            _ => {
                let line = LogPacket::decode(&item.payload).ok()?;
                (line.severity.name(), line.message)
            }
        };
        let (name, at, severity, text) =
            (quote(item.source), item.at_us.as_micros(), quote(severity), quote(&text));
        Some(format!(r#"{{"name":{name},"at_us":{at},"severity":{severity},"text":{text}}}"#))
    }

    fn node(&self, id: NodeId) -> String {
        match self.instances.iter().find(|i| i.handle.id == id) {
            _ if id == ALL_NODES => "all".to_string(),
            Some(instance) => instance.handle.name.to_string(),
            None => format!("node {id}"),
        }
    }
}

impl Instance {
    fn json(&self) -> String {
        let commands = list(self.handle.commands.iter().map(command_json));
        let params = list(self.params.iter().map(|p| {
            object(&[
                ("name", p.name),
                ("value", &p.value.to_string()),
                ("default", &p.default.to_string()),
                ("range", &p.range),
                ("doc", p.doc),
            ])
        }));
        let name = quote(self.handle.name);
        format!(r#"{{"name":{name},"commands":{commands},"params":{params}}}"#)
    }
}

fn command_json(command: &CommandMeta) -> String {
    let args = command.args.iter();
    let args = list(args.map(|a| object(&[("name", a.name), ("type", a.ty), ("default", a.default)])));
    let (name, doc) = (quote(&command.cli_name()), quote(command.doc));
    format!(r#"{{"name":{name},"doc":{doc},"args":{args}}}"#)
}

fn tlm_json(item: &Recorded) -> Option<String> {
    let values = item.schema.decode(&item.payload).ok()?;
    let fields = item.schema.fields.iter().zip(values);
    let fields = list(fields.map(|(field, value)| {
        object(&[("name", field.name), ("value", &value.to_string()), ("doc", field.doc)])
    }));
    let (name, at) = (quote(item.source), item.at_us.as_micros());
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

    #[test]
    fn times_are_sent_in_microseconds() {
        let item = |to| Recorded {
            at_us: Micros(1_500_000),
            source: "a",
            to,
            schema: LogPacket::SCHEMA,
            payload: Vec::new(),
        };
        let line = Feed::default().line_json(&item(To::Node(1))).unwrap();
        assert!(line.contains(r#""at_us":1500000,"#), "{line}");
        let tlm = tlm_json(&item(To::Tlm)).unwrap();
        assert!(tlm.contains(r#""at_us":1500000,"#), "{tlm}");
    }
}
