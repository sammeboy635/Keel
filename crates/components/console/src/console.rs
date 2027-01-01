use std::time::Duration;

use keel_core::error::Rejected;
use keel_core::params::{unknown, ParamAsk, ParamChange, ParamInfo};
use keel_core::prelude::*;
use keel_core::schema::hex;
use keel_core::system::KEEL;
use keel_support::history::History;

use crate::screen;
use crate::typist::{Answer, ConsoleAnswer, ConsoleLine};

/// How to type each line that isn't an instance's own command, and what it does.
pub const BUILT_IN: &[(&str, &str)] = &[
    ("param list", "List every instance's params"),
    ("param get <INST.PARAM>", "Read any param"),
    ("param set <INST.PARAM> <VAL>", "Change any param (checks its type and range)"),
    ("param reset <INST.PARAM>", "Reset any param to its default"),
    ("tlm list", "Show the latest tlm from every instance"),
    ("console show [INSTANCE] [N]", "Last N lines and messages, even hidden ones"),
    ("help", "Show this help"),
    ("quit", "Stop the program, or leave it if it's another one's"),
    ("restart", "Stop the program. What it runs on may start it again, as a board does"),
];

params! {
    pub struct ConsoleParams {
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
        Cmd(ConsoleCmd),
        Recorded(Msg) from all,
        /// Someone sent a line. A link sends those from another program to everyone.
        Line(Msg<ConsoleLine>),
        /// Time to print telemetry.
        PrintTlm every ConsoleParams.tlm_ms ms,
    }
}

/// Prints what every instance sends, and runs the lines that a `Terminal`, or any other component, sends
/// it as a `ConsoleLine`. Only whoever typed a line gets its answer, but everyone sees
/// what was done: commands that ran are logged, as are param changes.
///
/// It never waits for an instance, so a hung one can't hang it.
pub struct Console {
    /// How many lines and messages to keep for `console show`. It can be 0.
    pub keep: usize,
}

impl Component for Console {
    type Event = ConsoleEvent;
    type Params = ConsoleParams;
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        let mut state = State::new(self.keep);
        send!(ctx, ALL_NODES, ParamAsk {});

        while let Some(event) = ctx.next().await {
            match event {
                ConsoleEvent::Recorded(item) => {
                    ctx.handles.update(&item);
                    if let Some(change) = item.open::<ParamChange>() {
                        state.answer_setting(&change, &ctx);
                    }
                    state.record(item, &ctx.params(), &ctx.handles);
                }
                ConsoleEvent::Line(line) => {
                    let words: Vec<&str> = line.line.split_whitespace().collect();
                    let reply = Reply { node: line.src, number: line.number };
                    state.answer(&words, reply, &ctx);
                }
                ConsoleEvent::Cmd(ConsoleCmd::Mute { instance }) => {
                    if instance == KEEL || ctx.handles.find(&instance).is_some() {
                        state.muted.push(instance);
                    } else {
                        log!(ctx, WARN, "No instance to mute: {instance}");
                    }
                }
                ConsoleEvent::Cmd(ConsoleCmd::Unmute { instance }) => {
                    state.muted.retain(|name| *name != instance);
                }
                ConsoleEvent::PrintTlm => state.print_tlm(ctx.now(), &ctx.params(), &ctx.handles),
            }
        }
    }
}

/// Where an answer goes: to whoever sent the line with this number.
struct Reply {
    node: NodeId,
    number: u32,
}

impl Reply {
    fn send(self, answer: Answer, ctx: &Context<Console>) {
        let worked = answer.is_ok();
        let text = answer.unwrap_or_else(|Rejected(why)| why);
        send!(ctx, self.node, ConsoleAnswer { number: self.number, worked, text });
    }
}

fn is_quit(line: &str) -> bool {
    matches!(line, "quit" | "exit" | "restart")
}

/// The same one, if it hasn't stopped.
fn running(handle: &Handle) -> Result<&Handle, Rejected> {
    let stopped = || Rejected(format!("Module is not running: {}", handle.name));
    handle.running.then_some(handle).ok_or_else(stopped)
}

struct State {
    /// Log lines and messages, printed or not.
    history: History,
    muted: Vec<String>,
    /// Params being set, for those who typed that.
    setting: Vec<Setting>,
}

/// A param that an instance was sent, but hasn't set yet.
struct Setting {
    node: NodeId,
    name: String,
    value: String,
    reply: Reply,
}

impl State {
    fn new(keep: usize) -> Self {
        Self {
            history: History::new(keep),
            muted: Vec::new(),
            setting: Vec::new(),
        }
    }
}

/// Running lines.
impl State {
    fn answer(&mut self, words: &[&str], reply: Reply, ctx: &Context<Console>) {
        let answer = match words {
            [] => Ok(String::new()),
            [word] if is_quit(word) => {
                // In this order, or the answer may be too late.
                reply.send(Ok("Stopping".to_string()), ctx);
                return ctx.quit();
            }
            ["help"] => Ok(help(&ctx.handles)),
            ["param", "list"] => Ok(list_params(&ctx.handles)),
            ["param", "get", path] => get(path, &ctx.handles),
            ["param", "set", path, value] => return self.set(path, Some(value), reply, ctx),
            ["param", "reset", path] => return self.set(path, None, reply, ctx),
            ["tlm", "list"] => Ok(list_tlm(&ctx.handles)),
            ["console", "show", ..] if self.history.limit() == 0 => {
                Err(Rejected("This console doesn't keep old lines".to_string()))
            }
            ["console", "show", rest @ ..] => {
                let count = rest.iter().find_map(|w| w.parse().ok()).unwrap_or(20);
                let instance = rest.iter().copied().find(|w| w.parse::<usize>().is_err());
                Ok(self.show(instance, count, &ctx.handles).join("\n"))
            }
            [group @ ("param" | "tlm"), ..] => {
                Err(Rejected(format!("Unknown {group} command (try 'help')")))
            }
            [name, command @ ..] => match ctx.handles.find(name) {
                Some(handle) => running(handle).and_then(|handle| {
                    handle.command(ctx, command)?;
                    log!(ctx, HI, "Ran {}", words.join(" "));
                    Ok(String::new())
                }),
                None => Err(Rejected(format!("Unknown command: {name} (try 'help')"))),
            },
        };
        reply.send(answer, ctx);
    }

    /// Sets the param at `path`, such as `imu.baud`, or resets it without a value. Replies once the
    /// instance has, or right away if it can't be set to that.
    fn set(&mut self, path: &str, value: Option<&str>, reply: Reply, ctx: &Context<Console>) {
        let sent = find_param(path, &ctx.handles).and_then(|(handle, name)| {
            let value = handle.set_param(ctx, name, value)?;
            Ok((handle.id, name.to_string(), value.to_string()))
        });
        match sent {
            Ok((node, name, value)) => {
                self.setting.push(Setting { node, name, value, reply });
            }
            Err(error) => reply.send(Err(error), ctx),
        }
    }

    /// Tells whoever set this param that it's done.
    fn answer_setting(&mut self, change: &Msg<ParamChange>, ctx: &Context<Console>) {
        let is_done = |s: &Setting| {
            s.node == change.src && s.name == change.name && s.value == change.value
        };
        if let Some(n) = self.setting.iter().position(is_done) {
            let answer = format!("{}.{} = {}", ctx.name(change), change.name, change.value);
            self.setting.remove(n).reply.send(Ok(answer), ctx);
        }
    }

    /// The last `count` lines and messages in time order, printed or not. With an
    /// `instance`, only its lines and the messages it sent or received.
    fn show(&self, instance: Option<&str>, count: usize, handles: &Handles) -> Vec<String> {
        let wanted = |item: &&Msg| instance.is_none_or(|name| self.involves(item, name, handles));
        let mut items: Vec<_> = self.history.since(0).filter(wanted).collect();
        // Components send at the same time, so items can arrive slightly out of order.
        items.sort_by_key(|item| item.at);
        let skip = items.len().saturating_sub(count);
        items[skip..].iter().map(|item| text(item, handles)).collect()
    }

    fn involves(&self, item: &Msg, name: &str, handles: &Handles) -> bool {
        let received = match item.dst {
            _ if item.is_log() || item.is_tlm() => false,
            // A broadcast reached every node.
            ALL_NODES => handles.find(name).is_some(),
            dst => handles.name_of(dst) == name,
        };
        received || handles.name(item) == name
    }
}

/// Says what the param at `path` is, such as `imu.baud`.
fn get(path: &str, handles: &Handles) -> Answer {
    let (handle, name) = find_param(path, handles)?;
    let param = handle.params.iter().find(|param| param.name == name);
    let ParamInfo { value, default, range, .. } = param.ok_or_else(|| unknown(path))?;
    Ok(format!("{path} = {value} (default: {default}, range: {range})"))
}

/// The instance in `path`, if it's running, and the param's own name.
fn find_param<'a>(path: &'a str, handles: &'a Handles) -> Result<(&'a Handle, &'a str), Rejected> {
    let (instance, name) = path.split_once('.').ok_or_else(|| unknown(path))?;
    let handle = handles.find(instance).ok_or_else(|| unknown(path))?;
    Ok((running(handle)?, name))
}

fn help(handles: &Handles) -> String {
    let mut lines = vec!["Instance commands:".to_string()];
    for handle in handles.iter() {
        for c in handle.commands.iter() {
            let usage = c.usage(handle.name);
            lines.push(format!("  {usage:<36} {} (code {})", c.doc, c.code));
        }
    }
    lines.push("Built-in commands:".to_string());
    let built_in = BUILT_IN.iter();
    lines.extend(built_in.map(|(usage, doc)| format!("  {usage:<36} {doc}")));
    lines.join("\n")
}

fn list_params(handles: &Handles) -> String {
    let row = |name: &str, value: &str, default: &str, range: &str, doc: &str| {
        format!("{name:<24} {value:<8} {default:<8} {range:<14} {doc}")
    };
    let mut lines = vec![row("NAME", "VALUE", "DEFAULT", "RANGE", "DESC")];
    for handle in handles.iter() {
        for p in handle.params.iter() {
            let name = format!("{}.{}", handle.name, p.name);
            let (value, default) = (p.value.to_string(), p.default.to_string());
            lines.push(row(&name, &value, &default, &p.range, p.doc));
        }
    }
    lines.join("\n")
}

fn list_tlm(handles: &Handles) -> String {
    let row = |name: &str, value: &str, level: &str, doc: &str| {
        format!("{name:<24} {value:<12} {level:<5} {doc}")
    };
    let mut lines = vec![row("NAME", "VALUE", "LOG", "DESC")];
    for handle in handles.iter() {
        let Some(item) = &handle.tlm else { continue };
        for (field, value) in item.schema.decode(&item.payload).unwrap_or_default() {
            let name = format!("{}.{}", handle.name, field.name);
            let level = field.log.map_or("-", Severity::name);
            lines.push(row(&name, &value.to_string(), level, field.doc));
        }
    }
    lines.join("\n")
}

/// Printing.
impl State {
    fn record(&mut self, item: Msg, params: &ConsoleParams, handles: &Handles) {
        // Whoever typed the line shows its answer. `console show` would also repeat its own earlier ones.
        if item.is_tlm() || item.schema == ConsoleAnswer::SCHEMA {
            return;
        }
        if self.prints(&item, params, handles) {
            print(&item, params, handles);
        }
        self.history.add(item);
    }

    fn prints(&self, item: &Msg, params: &ConsoleParams, handles: &Handles) -> bool {
        let wanted = match item.decode::<LogPacket>() {
            Some(line) => line.severity >= params.level,
            None => params.messages || item.is_tlm(),
        };
        let sender = handles.name(item);
        wanted && !self.muted.iter().any(|name| *name == sender)
    }

    fn print_tlm(&self, at: Duration, params: &ConsoleParams, handles: &Handles) {
        for item in handles.tlm().filter(|item| self.prints(item, params, handles)) {
            print(&Msg { at, ..item.clone() }, params, handles);
        }
    }
}

fn print(item: &Msg, params: &ConsoleParams, handles: &Handles) {
    screen::print(&text(item, handles));
    if params.wire {
        let (size, bytes) = (item.payload.len(), hex(&item.payload));
        screen::print(&format!("{:>15} {size}B {bytes}", "proto"));
    }
}

fn text(item: &Msg, handles: &Handles) -> String {
    let fields = || item.schema.format(&item.payload);
    let (tag, text) = match item.decode::<LogPacket>() {
        Some(line) => (line.severity.name(), line.message),
        None if item.is_tlm() => ("TLM", fields()),
        None => {
            let (dst, name) = (handles.name_of(item.dst), item.schema.name);
            ("MSG", format!("-> {dst} {name}  {}", fields()))
        }
    };
    let (time, sender) = (item.at.as_secs_f64(), handles.name(item));
    format!("{time:>9.3} {tag:<5} {sender:<12} {text}")
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use keel_core::hub::Hub;
    use keel_core::messages::Packed;
    use keel_core::schema::Value;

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

    events! {
        enum NamedEvent {}
    }

    /// Only gives the handles it has.
    struct Named(mpsc::Sender<Handles>);

    impl Component for Named {
        type Event = NamedEvent;
        type Params = ();
        type Tlm = ();

        async fn run(self, ctx: Context<Self>) {
            self.0.send(ctx.handles.clone()).unwrap();
        }
    }

    /// Changes its telemetry a few times.
    struct Changer;

    impl Component for Changer {
        type Event = NamedEvent;
        type Params = ();
        type Tlm = TestTlm;

        async fn run(self, mut ctx: Context<Self>) {
            tlm!(ctx, on = true);
            tlm!(ctx, on = true);
            tlm!(ctx, n = 1, x = 1.5);
            tlm!(ctx, n = 0);
            tlm!(ctx, x = 2.5);
            assert!(ctx.tlm.on);
        }
    }

    /// Leaves its telemetry as it starts.
    struct Unchanged;

    impl Component for Unchanged {
        type Event = NamedEvent;
        type Params = ();
        type Tlm = TestTlm;

        async fn run(self, _: Context<Self>) {}
    }

    fn log(hub: &Hub, src: NodeId, severity: Severity, text: &str) {
        hub.send(src, ALL_NODES, &LogPacket { severity, message: text.to_string() });
    }

    /// What a console with instances a (node 1) and b (node 2) has after `send`, and their handles.
    fn after(send: impl FnOnce(&Hub)) -> (State, Handles) {
        let hub = Hub::new(Clock::os());
        for id in [1, 2] {
            hub.listen(id, &ALL_NODES, |_| true);
        }
        let (tx, recorded) = mpsc::channel();
        hub.listen(ALL_NODES, &subscribe::<Msg>(), move |item| tx.send(item.clone()).is_ok());
        send(&hub);
        hub.stop();
        record(recorded.iter().collect())
    }

    /// What that console has after these messages.
    fn record(recorded: Vec<Msg>) -> (State, Handles) {
        let (named, lists) = mpsc::channel();
        let mut system = System::new(Clock::os());
        system.spawn("a", 1, Named(named.clone()));
        system.spawn("b", 2, Named(named));
        // b starts last, so it has both.
        let mut handles = lists.into_iter().find(|list| list.find("b").is_some()).unwrap();
        system.shutdown();
        let mut state = State::new(KEEP);
        for item in recorded {
            handles.update(&item);
            state.record(item, &ConsoleParams::default(), &handles);
        }
        (state, handles)
    }

    /// Drops the time column.
    fn text(lines: Vec<String>) -> Vec<String> {
        lines.iter().map(|l| l[10..].to_string()).collect()
    }

    #[test]
    fn shows_what_was_not_printed() {
        let (state, handles) = after(|hub| {
            log(hub, 1, Severity::DIAG, "Step 1");
            hub.send(1, 2, &Note { n: 7 });
            log(hub, 2, Severity::WARN, "Step 2");
            hub.send(3, ALL_NODES, &Note { n: 0 });
        });
        let step1 = "DIAG  a            Step 1";
        let frame = "MSG   a            -> b Note  n=7";
        let step2 = "WARN  b            Step 2";
        let broadcast = "MSG   node 3       -> all Note  n=0";
        assert_eq!(text(state.show(None, 10, &handles)), [step1, frame, step2, broadcast]);
        assert_eq!(text(state.show(None, 1, &handles)), [broadcast]);
        assert_eq!(text(state.show(Some("a"), 10, &handles)), [step1, frame, broadcast]);
        assert!(state.show(Some("nobody"), 10, &handles).is_empty());
    }

    #[test]
    fn prints_only_what_params_and_mute_allow() {
        let (mut state, handles) = after(|_| {});
        let line = |src, severity| {
            let packet = LogPacket { severity, ..LogPacket::default() };
            let contents = Packed { schema: LogPacket::SCHEMA, payload: packet.to_bytes() };
            Msg { at: Duration::ZERO, src, origin: None, dst: ALL_NODES, contents }
        };
        let mut params = ConsoleParams::default();
        let prints = |state: &State, params: &ConsoleParams, src, severity| {
            state.prints(&line(src, severity), params, &handles)
        };
        assert!(prints(&state, &params, 1, Severity::LO));
        assert!(!prints(&state, &params, 1, Severity::DIAG));
        params.level = Severity::WARN;
        assert!(!prints(&state, &params, 1, Severity::HI));
        state.muted.push("a".to_string());
        assert!(!prints(&state, &params, 1, Severity::WARN));
        assert!(prints(&state, &params, 2, Severity::WARN));
    }

    #[test]
    fn history_is_bounded() {
        let (state, handles) = after(|hub| {
            for n in 0..KEEP + 5 {
                log(hub, 1, Severity::DIAG, &format!("Step {n}"));
            }
        });
        let lines = state.show(None, usize::MAX, &handles);
        assert_eq!(lines.len(), KEEP);
        assert!(lines[0].ends_with("Step 5"));
    }

    #[test]
    fn tlm_keeps_latest_and_logs_changes_that_have_text() {
        let mut system = System::new(Clock::os());
        let sent = system.tap();
        system.spawn("a", 1, Changer);
        system.spawn("b", 2, Unchanged);
        system.shutdown();
        // Not that they started and stopped.
        let (state, handles) = record(sent.iter().filter(|item| item.is_log() || item.is_tlm()).collect());
        let expected = [
            "WARN  a            On: true",
            "LO    a            Count 1, reading 1.5",
            "LO    a            Count 0, reading 1.5",
        ];
        assert_eq!(text(state.show(None, 10, &handles)), expected);

        let senders: Vec<_> = handles.tlm().map(|item| handles.name(item)).collect();
        assert_eq!(senders, ["a", "b"]);
        let Packed { schema, payload } = &handles.tlm().next().unwrap().contents;
        // n is 0, so it isn't sent.
        assert_eq!(payload[..], [0x08, 1, 0x19, 0, 0, 0, 0, 0, 0, 0x04, 0x40]);
        let values = [Value::Bool(true), Value::Uint(0), Value::Float(2.5)];
        let decoded = schema.decode(payload).unwrap();
        assert!(decoded.into_iter().map(|(_, value)| value).eq(values));
    }
}
