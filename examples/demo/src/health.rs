use std::sync::mpsc;
use std::time::Duration;

use keel_core::prelude::*;

tlm! {
    pub struct HealthTlm {
        watched: u32 => "Instances being checked",
        failing: u32 => "Instances that aren't answering or have stopped",
    }
}

commands! {
    pub enum HealthCmd {
        1 Status => "Log how every instance is doing",
    }
}

events! {
    pub enum HealthEvent {
        Cmd(HealthCmd),
        Instance(Handle),
        /// Time to check everyone.
        Tick,
    }
}

/// Warns when an instance hangs or stops, and says when it recovers.
pub struct Health {
    /// How often to check, and so how long an instance has to answer.
    pub period: Duration,
}

#[derive(Clone, Copy, PartialEq)]
enum Status {
    Answering,
    NotAnswering,
    Stopped,
}

struct Watched {
    handle: Handle,
    status: Status,
    /// What the check that's under way has found so far.
    found: Status,
}

impl Component for Health {
    type Event = HealthEvent;
    type Params = ();
    type Tlm = HealthTlm;

    fn run(self, rx: Inbox<Self>, mut ctx: Context<Self>) {
        let timer = ctx.timer(|| HealthEvent::Tick);
        timer.every(self.period);
        let (answer, answers) = mpsc::channel();
        let mut watched: Vec<Watched> = Vec::new();

        for event in rx {
            match event {
                HealthEvent::Instance(handle) => {
                    // Counts as having passed a check, and joins in from the next one.
                    let (status, found) = (Status::Answering, Status::Answering);
                    watched.push(Watched { handle, status, found });
                    ctx.tlm.update(|t| t.watched += 1);
                }
                HealthEvent::Tick => {
                    for n in answers.try_iter() {
                        let w: &mut Watched = &mut watched[n];
                        w.found = Status::Answering;
                    }
                    for (n, w) in watched.iter_mut().enumerate() {
                        if w.status != w.found {
                            w.status = w.found;
                            ctx.log.write(w.severity(), w.text());
                        }
                        // Runs on the instance's thread, so only if that isn't stuck.
                        let answer = answer.clone();
                        let sent = w.handle.call(move |_| {
                            let _ = answer.send(n);
                        });
                        w.found = if sent { Status::NotAnswering } else { Status::Stopped };
                    }
                    let failing = watched.iter().filter(|w| w.status != Status::Answering).count();
                    if ctx.tlm.failing != failing as u32 {
                        ctx.tlm.update(|t| t.failing = failing as u32);
                    }
                }
                HealthEvent::Cmd(HealthCmd::Status) => {
                    for w in &watched {
                        ctx.log.write(w.severity(), w.text());
                    }
                }
            }
        }
    }
}

impl Watched {
    fn severity(&self) -> Severity {
        match self.status {
            Status::Answering => Severity::HI,
            Status::NotAnswering | Status::Stopped => Severity::WARN,
        }
    }

    fn text(&self) -> String {
        let status = match self.status {
            Status::Answering => "is answering",
            Status::NotAnswering => "isn't answering",
            Status::Stopped => "has stopped",
        };
        format!("{} {status}", self.handle.name)
    }
}
