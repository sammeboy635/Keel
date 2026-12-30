//! The component: what each line shows, and when it's drawn.

use keel_core::prelude::*;
use keel_core::schema::Value;

use crate::screen::{Error, Screen, ScreenPins, COLUMNS, LINES};

params! {
    pub struct DisplayParams {
        enabled: bool = true => "Off turns the screen off, which also keeps it from wearing out",
    }
}

telemetry! {
    pub struct DisplayTlm {
        working: bool, LO "Working: {working}" => "The screen is on; false if it's off or failed",
    }
}

commands! {
    pub enum DisplayCmd {
        1 Show { line: usize, what: String } => "Show telemetry, such as lora.rssi_dbm, or a word on a line",
        2 Clear { line: usize } => "Show nothing on a line",
    }
}

events! {
    pub enum DisplayEvent {
        Cmd(DisplayCmd),
        /// Includes the telemetry of every component.
        Recorded(Message),
        Switched on DisplayParams.enabled,
        /// As often as anyone can read. Only the lines that changed are sent to the screen.
        Draw every 200 ms,
        /// Starts the screen again if it failed.
        Retry every 10 s,
    }
}

/// Shows a value or a word on each line of the screen.
///
/// Spawn it before the components whose telemetry it shows, or it misses what they start with.
pub struct Display {
    pub pins: ScreenPins,
    /// What each line shows at first. With a dot it's telemetry, such as `lora.rssi_dbm`: the name of
    /// the instance and of the value. Anything else is shown as it is.
    pub lines: [&'static str; LINES],
}

impl Component for Display {
    type Event = DisplayEvent;
    type Params = DisplayParams;
    type Tlm = DisplayTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let screen = match Screen::new(self.pins) {
            Ok(screen) => screen,
            Err(error) => return log!(ctx, WARN, "Can't use the screen: {error}"),
        };
        let mut page = Page {
            screen,
            lines: self.lines.map(str::to_string),
            shown: Default::default(),
            latest: Vec::new(),
        };
        page.switch(&mut ctx);

        while let Some(event) = ctx.next().await {
            match event {
                DisplayEvent::Cmd(DisplayCmd::Show { line, what }) => page.set(line, what, &ctx),
                DisplayEvent::Cmd(DisplayCmd::Clear { line }) => {
                    page.set(line, String::new(), &ctx);
                }
                DisplayEvent::Recorded(item) => page.keep(item),
                DisplayEvent::Switched => page.switch(&mut ctx),
                DisplayEvent::Draw if ctx.tlm.working => {
                    if let Err(error) = page.draw() {
                        failed(error, &mut ctx);
                    }
                }
                DisplayEvent::Retry if ctx.params().enabled => page.switch(&mut ctx),
                DisplayEvent::Draw | DisplayEvent::Retry => {}
            }
        }
    }
}

struct Page {
    screen: Screen,
    /// What each line is for, such as `lora.rssi_dbm`.
    lines: [String; LINES],
    /// The text that's on the screen now.
    shown: [String; LINES],
    /// The last telemetry from each instance.
    latest: Vec<Message>,
}

impl Page {
    /// Turns the screen on or off, as `enabled` says. If it's already on, nothing changes.
    fn switch(&mut self, ctx: &mut Context<Display>) {
        if !ctx.params().enabled {
            tlm!(ctx, working = false);
            if let Err(error) = self.screen.turn_off() {
                log!(ctx, WARN, "Can't turn the screen off: {error}");
            }
        } else if !ctx.tlm.working {
            // It starts empty.
            self.shown = Default::default();
            match self.screen.start() {
                Ok(()) => tlm!(ctx, working = true),
                Err(error) => failed(error, ctx),
            }
        }
    }

    /// Changes what a line is for. Operators count them from 1.
    fn set(&mut self, line: usize, what: String, ctx: &Context<Display>) {
        match line.checked_sub(1).and_then(|index| self.lines.get_mut(index)) {
            Some(old) => *old = what,
            None => log!(ctx, WARN, "No line {line}: they go from 1 to {LINES}"),
        }
    }

    fn keep(&mut self, item: Message) {
        if item.to != To::Tlm {
            return;
        }
        match self.latest.iter_mut().find(|old| old.source == item.source) {
            Some(old) => *old = item,
            None => self.latest.push(item),
        }
    }

    fn draw(&mut self) -> Result<(), Error> {
        for line in 0..LINES {
            let text = self.text(&self.lines[line]);
            if text != self.shown[line] {
                self.screen.draw(line, &text);
                self.shown[line] = text;
            }
        }
        self.screen.show()
    }

    /// The value's name on the left and the value on the right. Only the value if both don't fit.
    fn text(&self, what: &str) -> String {
        let Some((instance, name)) = what.split_once('.') else {
            return what.to_string();
        };
        let value = match self.value(instance, name) {
            Some(Value::Float(value)) => ((value * 100.0).round() / 100.0).to_string(),
            Some(value) => value.to_string(),
            // Misspelled, or it hasn't started.
            None => return format!("{what}?"),
        };
        if name.len() + 1 + value.len() > COLUMNS {
            return value;
        }
        let width = COLUMNS - name.len();
        format!("{name}{value:>width$}")
    }

    fn value(&self, instance: &str, name: &str) -> Option<Value> {
        let Message { schema, payload, .. } =
            self.latest.iter().find(|item| item.source == instance)?;
        let index = schema.fields.iter().position(|field| field.name == name)?;
        schema.decode(payload).ok()?.into_iter().nth(index)
    }
}

fn failed(error: Error, ctx: &mut Context<Display>) {
    log!(ctx, WARN, "Will try again: {error}");
    tlm!(ctx, working = false);
}
