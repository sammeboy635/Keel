use std::collections::BTreeMap;
use keel_core::hub::{InstanceRecovered, InstanceStopped, InstanceStuck};
use keel_core::prelude::*;

telemetry! {
    pub struct HealthTlm {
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
        Stuck(InstanceStuck) from bus,
        Recovered(InstanceRecovered) from bus,
        Stopped(InstanceStopped) from bus,
    }
}

/// Warns when an instance hangs or stops, and says when it recovers. The hub notices that, and tells
/// everyone. Spawn this first, or it doesn't hear about those that stop before.
pub struct Health;

#[derive(Clone, Copy)]
enum Problem {
    NotAnswering,
    Stopped,
}

impl Component for Health {
    type Event = HealthEvent;
    type Params = ();
    type Tlm = HealthTlm;

    async fn run(self, mut ctx: Context<Self>) {
        // Only the instances that have one.
        let mut problems: BTreeMap<NodeId, Problem> = BTreeMap::new();

        while let Some(event) = ctx.next().await {
            match event {
                HealthEvent::Stuck(InstanceStuck { id }) => {
                    problems.insert(id, Problem::NotAnswering);
                    log_status(&ctx, id, Some(Problem::NotAnswering));
                }
                HealthEvent::Recovered(InstanceRecovered { id }) => {
                    problems.remove(&id);
                    log_status(&ctx, id, None);
                }
                HealthEvent::Stopped(InstanceStopped { id }) => {
                    problems.insert(id, Problem::Stopped);
                    log_status(&ctx, id, Some(Problem::Stopped));
                }
                HealthEvent::Cmd(HealthCmd::Status) => {
                    for handle in ctx.handles.iter() {
                        log_status(&ctx, handle.id, problems.get(&handle.id).copied());
                    }
                }
            }
            tlm!(ctx, failing = problems.len() as u32);
        }
    }
}

fn log_status(ctx: &Context<Health>, id: NodeId, problem: Option<Problem>) {
    let name = ctx.handles.name_of(id);
    match problem {
        None => log!(ctx, HI, "{name} is answering"),
        Some(Problem::NotAnswering) => log!(ctx, WARN, "{name} isn't answering"),
        Some(Problem::Stopped) => log!(ctx, WARN, "{name} has stopped"),
    }
}
