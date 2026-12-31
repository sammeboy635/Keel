use std::io::{self, Write};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use keel_core::error::Rejected;
use keel_core::params::{unknown, ParamChange, ParamInfo};
use keel_core::prelude::*;
use keel_core::schema::{hex, Value};
use keel_core::system::BUS;
use keel_support::history::History;

/// How long to wait for an answer, such as an instance's param.
const TIMEOUT: Duration = Duration::from_secs(5);

/// How to type each line that isn't an instance's own command, and what it does.
pub const BUILT_IN: &[(&str, &str)] = &[
    ("param list", "List every instance's params"),
    ("param get <INST.PARAM>", "Read any param"),
    ("param set <INST.PARAM> <VAL>", "Change any param (checks its type and range)"),
    ("param reset <INST.PARAM>", "Reset any param to its default"),
    ("tlm list", "Show the latest tlm from every instance"),
    ("console show [INSTANCE] [N]", "Last N lines and messages, even hidden ones"),
    ("help", "Show this help"),
    ("quit", "Stop the program"),
];

params! {
    pub struct ConsoleParams {
        print: bool = true => "Print anything",
        level: Severity = Severity::LO => "Lowest severity to print",
        messages: bool = false => "Print every message between nodes",
        wire: bool = false => "Print the proto3 bytes of each line",
        tlm_ms: u32 = 0, 0..=3_600_000 => "Milliseconds between printing all tlm (0 = off)",
    }
}

commands! {
    pub enum ConsoleCmd {
        1 Mute { instance: String } => "Stop printing one instance until restart",
        2 Unmute { instance: String } => "Print it again",
    }
}

events! {
    pub enum ConsoleEvent {
        Cmd(ConsoleCmd) to self,
        Instance(Handle),
        Recorded(Msg) from all,
        /// An instance's params, when it starts.
        Params((&'static str, Vec<ParamInfo>)),
        /// Someone typed a line; see `run`.
        Line((String, Sender<Answer>)),
        /// The terminal can't be read any more.
        Stopped,
        /// Time to print telemetry.
        PrintTlm every ConsoleParams.tlm_ms ms,
    }
}

/// The answer to a line. It can be empty.
pub type Answer = Result<String, Rejected>;

/// Prints what every instance sends, and runs typed lines, from the terminal and from
/// anything else that calls `run`. Only whoever typed a line gets its answer, but everyone sees
/// what was done: commands that ran are logged, as are param changes.
///
/// It never waits for an instance, so a hung one can't hang it.
pub struct Console {
    /// Goes before each line typed in the terminal. With `None`, it doesn't read the terminal.
    pub prompt: Option<&'static str>,
    /// How many lines and messages to keep for `console show`. It can be 0.
    pub keep: usize,
}

impl Component for Console {
    type Event = ConsoleEvent;
    type Params = ConsoleParams;
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let _terminal =
            self.prompt.map(|prompt| ctx.source(read_lines(prompt), ConsoleEvent::Stopped));
        let mut state = State::new(self.keep);
        state.add(ctx.handle(), &ctx);

        while let Some(event) = ctx.next().await {
            match event {
                ConsoleEvent::Instance(handle) => state.add(handle, &ctx),
                ConsoleEvent::Params((name, params)) => {
                    if let Some(instance) = state.find_mut(name) {
                        instance.params = params;
                    }
                }
                ConsoleEvent::Recorded(item) => {
                    if let Some(change) = item.open::<ParamChange>() {
                        state.param_changed(&change);
                    }
                    state.record(item, &ctx.params());
                }
                ConsoleEvent::Line((line, reply)) => {
                    let words: Vec<&str> = line.split_whitespace().collect();
                    state.answer(&words, reply, &ctx);
                }
                ConsoleEvent::Stopped => ctx.quit(),
                ConsoleEvent::Cmd(ConsoleCmd::Mute { instance }) => {
                    if instance == BUS || state.find(&instance).is_some() {
                        state.muted.push(instance);
                    } else {
                        log!(ctx, WARN, "No instance to mute: {instance}");
                    }
                }
                ConsoleEvent::Cmd(ConsoleCmd::Unmute { instance }) => {
                    state.muted.retain(|name| *name != instance);
                }
                ConsoleEvent::PrintTlm => state.print_tlm(ctx.now(), &ctx.params()),
            }
        }
    }
}

/// Runs `line` as if typed in the terminal, and waits for the answer. Not for a component's
/// own thread, which shouldn't wait: send `ConsoleEvent::Line` there.
pub fn run(console: &Address<ConsoleEvent>, line: &str) -> Answer {
    let (reply, answer) = mpsc::channel();
    console.send(ConsoleEvent::Line((line.to_string(), reply)));
    wait(&answer)
}

fn wait(answer: &Receiver<Answer>) -> Answer {
    answer.recv_timeout(TIMEOUT).unwrap_or_else(|error| {
        let text = match error {
            RecvTimeoutError::Timeout => "No answer yet, but it may still happen",
            RecvTimeoutError::Disconnected => "Not running",
        };
        Err(Rejected(text.to_string()))
    })
}

/// Waits for the next line typed in the terminal each time it's called, after printing the answer
/// to the last one. The end of the input counts as `quit`.
fn read_lines(prompt: &'static str) -> impl FnMut() -> io::Result<ConsoleEvent> {
    println!("{prompt} ready. Type 'help' for commands.");
    let mut asked: Option<(String, Receiver<Answer>)> = None;
    move || {
        if let Some((line, answer)) = asked.take() {
            match wait(&answer) {
                Ok(text) if text.is_empty() => {}
                Ok(text) => println!("{text}"),
                Err(error) => println!("{error}"),
            }
            // The program is stopping, so don't ask for another line.
            while is_quit(line.trim()) {
                thread::park();
            }
        }
        print!("{prompt}> ");
        let _ = io::stdout().flush();
        let mut line = String::new();
        if io::stdin().read_line(&mut line)? == 0 {
            line = "quit".to_string();
        }
        let (reply, answer) = mpsc::channel();
        asked = Some((line.clone(), answer));
        Ok(ConsoleEvent::Line((line, reply)))
    }
}

fn is_quit(line: &str) -> bool {
    matches!(line, "quit" | "exit")
}

/// Has the instance send its params, as an event.
fn ask_params(handle: &Handle, ctx: &Context<Console>) {
    let (name, console) = (handle.name, ctx.address());
    handle.ask_params(move |params| {
        console.send(ConsoleEvent::Params((name, params)));
    });
}

/// Says what the param at `path` is, from all those of its instance.
fn describe(path: &str, name: &str, params: Vec<ParamInfo>) -> Answer {
    let param = params.into_iter().find(|param| param.name == name);
    let ParamInfo { value, default, range, .. } = param.ok_or_else(|| unknown(path))?;
    Ok(format!("{path} = {value} (default: {default}, range: {range})"))
}

struct Instance {
    handle: Handle,
    params: Vec<ParamInfo>,
}

struct State {
    /// Including the console itself.
    instances: Vec<Instance>,
    /// Log lines and messages, printed or not.
    history: History,
    /// The last telemetry from each instance.
    tlm: Vec<Msg>,
    muted: Vec<String>,
    /// Params being set, for those who typed that.
    setting: Vec<Setting>,
}

/// A param that an instance was sent, but hasn't set yet.
struct Setting {
    instance: &'static str,
    name: String,
    value: String,
    reply: Sender<Answer>,
}

impl State {
    fn new(keep: usize) -> Self {
        Self {
            instances: Vec::new(),
            history: History::new(keep),
            tlm: Vec::new(),
            muted: Vec::new(),
            setting: Vec::new(),
        }
    }
}

/// Running lines.
impl State {
    fn answer(&mut self, words: &[&str], reply: Sender<Answer>, ctx: &Context<Console>) {
        let answer = match words {
            [] => Ok(String::new()),
            [word] if is_quit(word) => {
                ctx.quit();
                Ok("Stopping".to_string())
            }
            ["help"] => Ok(self.help()),
            ["param", "list"] => Ok(self.list_params()),
            ["param", "get", path] => match self.find_param(path) {
                // The instance replies. If it has stopped, this drops `reply`, which also tells whoever waits.
                Ok((instance, name)) => {
                    let (path, name) = (path.to_string(), name.to_string());
                    instance.handle.ask_params(move |params| {
                        let _ = reply.send(describe(&path, &name, params));
                    });
                    return;
                }
                Err(error) => Err(error),
            },
            ["param", "set", path, value] => return self.set(path, Some(value), reply, ctx),
            ["param", "reset", path] => return self.set(path, None, reply, ctx),
            ["tlm", "list"] => Ok(self.list_tlm()),
            ["console", "show", ..] if self.history.limit() == 0 => {
                Err(Rejected("This console doesn't keep old lines".to_string()))
            }
            ["console", "show", rest @ ..] => {
                let count = rest.iter().find_map(|w| w.parse().ok()).unwrap_or(20);
                let instance = rest.iter().copied().find(|w| w.parse::<usize>().is_err());
                Ok(self.show(instance, count).join("\n"))
            }
            [group @ ("param" | "tlm"), ..] => {
                Err(Rejected(format!("Unknown {group} command (try 'help')")))
            }
            [name, command @ ..] => match self.find(name) {
                Some(instance) => instance.handle.command(&ctx.bus, command).map(|()| {
                    log!(ctx, HI, "Ran {}", words.join(" "));
                    String::new()
                }),
                None => Err(Rejected(format!("Unknown command: {name} (try 'help')"))),
            },
        };
        let _ = reply.send(answer);
    }

    /// Sets the param at `path`, such as `imu.baud`, or resets it without a value. Replies once the
    /// instance has, or right away if it can't be set to that.
    fn set(&mut self, path: &str, value: Option<&str>, reply: Sender<Answer>, ctx: &Context<Console>) {
        let sent = self.find_param(path).and_then(|(instance, name)| {
            let value = instance.handle.set_param(&ctx.bus, name, value)?;
            Ok((instance.handle.name, name.to_string(), value.to_string()))
        });
        match sent {
            Ok((instance, name, value)) => {
                self.setting.push(Setting { instance, name, value, reply });
            }
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    /// Notes a param's new value, and tells whoever set it.
    fn param_changed(&mut self, change: &Msg<ParamChange>) {
        let Some(instance) = self.find_mut(change.source) else { return };
        if let Some(param) = instance.params.iter_mut().find(|param| param.name == change.name) {
            param.value = Value::Text(change.value.clone());
        }
        let is_done = |s: &Setting| {
            s.instance == change.source && s.name == change.name && s.value == change.value
        };
        if let Some(n) = self.setting.iter().position(is_done) {
            let answer = format!("{}.{} = {}", change.source, change.name, change.value);
            let _ = self.setting.remove(n).reply.send(Ok(answer));
        }
    }

    /// The instance in `path`, and the param's own name.
    fn find_param<'a>(&self, path: &'a str) -> Result<(&Instance, &'a str), Rejected> {
        let (instance, name) = path.split_once('.').ok_or_else(|| unknown(path))?;
        Ok((self.find(instance).ok_or_else(|| unknown(path))?, name))
    }

    fn help(&self) -> String {
        let mut lines = vec!["Instance commands:".to_string()];
        for Instance { handle, .. } in &self.instances {
            for c in &handle.commands {
                let usage = c.usage(handle.name);
                lines.push(format!("  {usage:<36} {} (code {})", c.doc, c.code));
            }
        }
        lines.push("Built-in commands:".to_string());
        let built_in = BUILT_IN.iter();
        lines.extend(built_in.map(|(usage, doc)| format!("  {usage:<36} {doc}")));
        lines.join("\n")
    }

    fn list_params(&self) -> String {
        let row = |name: &str, value: &str, default: &str, range: &str, doc: &str| {
            format!("{name:<24} {value:<8} {default:<8} {range:<14} {doc}")
        };
        let mut lines = vec![row("NAME", "VALUE", "DEFAULT", "RANGE", "DESC")];
        for instance in &self.instances {
            for p in &instance.params {
                let name = format!("{}.{}", instance.handle.name, p.name);
                let (value, default) = (p.value.to_string(), p.default.to_string());
                lines.push(row(&name, &value, &default, &p.range, p.doc));
            }
        }
        lines.join("\n")
    }

    fn list_tlm(&self) -> String {
        let row = |name: &str, value: &str, level: &str, doc: &str| {
            format!("{name:<24} {value:<12} {level:<5} {doc}")
        };
        let mut lines = vec![row("NAME", "VALUE", "LOG", "DESC")];
        for item in &self.tlm {
            let values = item.schema.decode(&item.payload).unwrap_or_default();
            for (field, value) in item.schema.fields.iter().zip(values) {
                let name = format!("{}.{}", item.source, field.name);
                let level = field.log.map_or("-", Severity::name);
                lines.push(row(&name, &value.to_string(), level, field.doc));
            }
        }
        lines.join("\n")
    }

    /// The last `count` lines and messages in time order, printed or not. With an
    /// `instance`, only its lines and the messages it sent or received.
    fn show(&self, instance: Option<&str>, count: usize) -> Vec<String> {
        let wanted = |item: &&Msg| instance.is_none_or(|name| self.involves(item, name));
        let mut items: Vec<_> = self.history.since(0).filter(wanted).collect();
        // Components send at the same time, so items can arrive slightly out of order.
        items.sort_by_key(|item| item.at);
        let skip = items.len().saturating_sub(count);
        items[skip..].iter().map(|item| self.text(item)).collect()
    }

    fn involves(&self, item: &Msg, name: &str) -> bool {
        let received = match item.to {
            // A broadcast reached every node.
            To::Node(ALL_NODES) => self.find(name).is_some(),
            To::Node(dst) => self.node(dst) == name,
            To::Log | To::Tlm => false,
        };
        received || item.source == name
    }
}

/// Printing.
impl State {
    fn record(&mut self, item: Msg, params: &ConsoleParams) {
        match item.to {
            To::Node(_) | To::Log => {}
            To::Tlm => {
                match self.tlm.iter_mut().find(|old| old.source == item.source) {
                    Some(old) => *old = item,
                    None => self.tlm.push(item),
                }
                return;
            }
        }
        if self.prints(&item, params) {
            self.print(&item, params);
        }
        self.history.add(item);
    }

    fn prints(&self, item: &Msg, params: &ConsoleParams) -> bool {
        let wanted = match item.to {
            To::Node(_) => params.messages,
            To::Log => item.decode::<LogPacket>().is_some_and(|p| p.severity >= params.level),
            To::Tlm => true,
        };
        wanted && params.print && !self.muted.iter().any(|name| *name == item.source)
    }

    fn print_tlm(&self, at: Duration, params: &ConsoleParams) {
        for item in self.tlm.iter().filter(|item| self.prints(item, params)) {
            self.print(&Msg { at, ..item.clone() }, params);
        }
    }

    fn print(&self, item: &Msg, params: &ConsoleParams) {
        println!("{}", self.text(item));
        if params.wire {
            let (size, bytes) = (item.payload.len(), hex(&item.payload));
            println!("{:>15} {size}B {bytes}", "proto");
        }
    }

    fn text(&self, item: &Msg) -> String {
        let fields = || item.schema.format(&item.payload);
        let (tag, text) = match item.to {
            To::Node(dst) => {
                let (dst, name) = (self.node(dst), item.schema.name);
                ("MSG", format!("-> {dst} {name}  {}", fields()))
            }
            To::Tlm => ("TLM", fields()),
            To::Log => match item.decode::<LogPacket>() {
                Some(line) => (line.severity.name(), line.message),
                None => ("LOG", fields()),
            },
        };
        let (time, source) = (item.at.as_secs_f64(), item.source);
        format!("{time:>9.3} {tag:<5} {source:<12} {text}")
    }

    /// Names a node, so messages read `-> health` and not `-> 4`.
    fn node(&self, id: NodeId) -> String {
        match self.instances.iter().find(|i| i.handle.id == id) {
            _ if id == ALL_NODES => "all".to_string(),
            Some(instance) => instance.handle.name.to_string(),
            None => format!("node {id}"),
        }
    }
}

impl State {
    fn add(&mut self, handle: Handle, ctx: &Context<Console>) {
        ask_params(&handle, ctx);
        self.instances.push(Instance { handle, params: Vec::new() });
    }

    fn find(&self, name: &str) -> Option<&Instance> {
        self.instances.iter().find(|i| i.handle.name == name)
    }

    fn find_mut(&mut self, name: &str) -> Option<&mut Instance> {
        self.instances.iter_mut().find(|i| i.handle.name == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keel_core::hub::Hub;
    use keel_core::bus::{Bus, Hears};
    use keel_core::messages::Packed;
    use keel_core::tlm::Tlm;

    const KEEP: usize = 100;

    telemetry! {
        struct TestTlm {
            on: bool, WARN "On: {on}" => "Flag",
            n: u32, LO "Count {n}, reading {x}" => "Count",
            x: f64 => "Reading",
        }
    }

    messages! {
        9 Note { 1 n: u32 }
    }

    /// What a console with instances a (node 1) and b (node 2) has after `send`.
    fn after(send: impl FnOnce(&dyn Fn(&'static str) -> Bus)) -> State {
        let hub = Hub::new(Clock::os());
        for id in [1, 2] {
            hub.listen(Hears::To(id), |_| true);
        }
        let (tx, recorded) = mpsc::channel();
        hub.listen(Hears::All, move |item| tx.send(item.clone()).is_ok());
        send(&|name| hub.bus(name, 1));
        hub.stop();
        let mut state = State::new(KEEP);
        for (name, id) in [("a", 1), ("b", 2)] {
            let handle = Handle::new(name, id, Vec::new(), |name, _| Err(unknown(name)), |_| false);
            state.instances.push(Instance { handle, params: Vec::new() });
        }
        for item in recorded {
            state.record(item, &ConsoleParams::default());
        }
        state
    }

    /// Drops the time column.
    fn text(lines: Vec<String>) -> Vec<String> {
        lines.iter().map(|l| l[10..].to_string()).collect()
    }

    #[test]
    fn shows_what_was_not_printed() {
        let state = after(|bus| {
            bus("a").log(Severity::DIAG, "Step 1");
            bus("a").send(2, &Note { n: 7 });
            bus("b").log(Severity::WARN, "Step 2");
            bus("c").send(ALL_NODES, &Note { n: 0 });
        });
        let step1 = "DIAG  a            Step 1";
        let frame = "MSG   a            -> b Note  n=7";
        let step2 = "WARN  b            Step 2";
        let broadcast = "MSG   c            -> all Note  n=0";
        assert_eq!(text(state.show(None, 10)), [step1, frame, step2, broadcast]);
        assert_eq!(text(state.show(None, 1)), [broadcast]);
        assert_eq!(text(state.show(Some("a"), 10)), [step1, frame, broadcast]);
        assert!(state.show(Some("nobody"), 10).is_empty());
    }

    #[test]
    fn prints_only_what_params_and_mute_allow() {
        let mut state = after(|_| {});
        let line = |source, severity| {
            let packet = LogPacket { severity, ..LogPacket::default() };
            let contents = Packed { schema: LogPacket::SCHEMA, payload: packet.to_bytes() };
            Msg { at: Duration::ZERO, source, src: 1, to: To::Log, contents }
        };
        let mut params = ConsoleParams::default();
        let prints = |state: &State, params: &ConsoleParams, source, severity| {
            state.prints(&line(source, severity), params)
        };
        assert!(prints(&state, &params, "a", Severity::LO));
        assert!(!prints(&state, &params, "a", Severity::DIAG));
        params.level = Severity::WARN;
        assert!(!prints(&state, &params, "a", Severity::HI));
        state.muted.push("a".to_string());
        assert!(!prints(&state, &params, "a", Severity::WARN));
        assert!(prints(&state, &params, "b", Severity::WARN));
        params.print = false;
        assert!(!prints(&state, &params, "b", Severity::FATAL));
    }

    #[test]
    fn history_is_bounded() {
        let state = after(|bus| {
            for n in 0..KEEP + 5 {
                bus("a").log(Severity::DIAG, format!("Step {n}"));
            }
        });
        let lines = state.show(None, usize::MAX);
        assert_eq!(lines.len(), KEEP);
        assert!(lines[0].ends_with("Step 5"));
    }

    #[test]
    fn tlm_keeps_latest_and_logs_changes_that_have_text() {
        let state = after(|bus| {
            let mut a = Tlm::<TestTlm>::new(bus("a"));
            let b = Tlm::<TestTlm>::new(bus("b"));
            a.update(|t| t.on = true);
            a.update(|t| t.on = true);
            a.update(|t| {
                t.n = 1;
                t.x = 1.5;
            });
            a.update(|t| t.n = 0);
            a.update(|t| t.x = 2.5);
            assert!(a.on && !b.on);
        });
        let expected = [
            "WARN  a            On: true",
            "LO    a            Count 1, reading 1.5",
            "LO    a            Count 0, reading 1.5",
        ];
        assert_eq!(text(state.show(None, 10)), expected);

        let sources: Vec<_> = state.tlm.iter().map(|item| item.source).collect();
        assert_eq!(sources, ["a", "b"]);
        let Packed { schema, payload } = &state.tlm[0].contents;
        // n is 0, so it isn't sent.
        assert_eq!(payload[..], [0x08, 1, 0x19, 0, 0, 0, 0, 0, 0, 0x04, 0x40]);
        let values = [Value::Bool(true), Value::Uint(0), Value::Float(2.5)];
        assert_eq!(schema.decode(payload).unwrap(), values);
    }
}
