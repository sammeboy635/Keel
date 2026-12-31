use keel_core::hub::{InstanceRecovered, InstanceStopped, InstanceStuck};
use keel_core::prelude::*;

telemetry! {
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
        Cmd(HealthCmd) to self,
        Instance(Handle),
        Stuck(InstanceStuck) from bus,
        Recovered(InstanceRecovered) from bus,
        Stopped(InstanceStopped) from bus,
    }
}

/// Warns when an instance hangs or stops, and says when it recovers. The hub notices that, and tells
/// everyone. Spawn this first, or it doesn't hear about those that stop before.
pub struct Health;

#[derive(Clone, Copy, PartialEq)]
enum Status {
    Answering,
    NotAnswering,
    Stopped,
}

struct Watched {
    handle: Handle,
    status: Status,
}

impl Component for Health {
    type Event = HealthEvent;
    type Params = ();
    type Tlm = HealthTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let mut watched: Vec<Watched> = Vec::new();

        while let Some(event) = ctx.next().await {
            match event {
                HealthEvent::Instance(handle) => {
                    watched.push(Watched { handle, status: Status::Answering });
                    tlm!(ctx, watched += 1);
                }
                HealthEvent::Stuck(InstanceStuck { id }) => {
                    changed(&mut watched, id, Status::NotAnswering, &mut ctx);
                }
                HealthEvent::Recovered(InstanceRecovered { id }) => {
                    changed(&mut watched, id, Status::Answering, &mut ctx);
                }
                HealthEvent::Stopped(InstanceStopped { id }) => {
                    changed(&mut watched, id, Status::Stopped, &mut ctx);
                }
                HealthEvent::Cmd(HealthCmd::Status) => {
                    for w in &watched {
                        ctx.bus.log(w.severity(), w.text());
                    }
                }
            }
        }
    }
}

/// Notes and logs an instance's new status.
fn changed(watched: &mut [Watched], id: NodeId, status: Status, ctx: &mut Context<Health>) {
    if let Some(w) = watched.iter_mut().find(|w| w.handle.id == id) {
        w.status = status;
        ctx.bus.log(w.severity(), w.text());
    }
    let failing = watched.iter().filter(|w| w.status != Status::Answering).count();
    tlm!(ctx, failing = failing as u32);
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
