use keel_core::prelude::*;

use crate::receiver::GnssPosition;

events! {
    pub enum MonitorEvent {
        Position(GnssPosition) from Monitor.receiver,
    }
}

/// Counts the positions of one receiver, always the same one.
pub struct Monitor {
    /// Its node ID.
    pub receiver: NodeId,
}

impl Component for Monitor {
    type Event = MonitorEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, ctx: Context<Self>) {
        let mut heard = 0;
        while let Some(event) = rx.next().await {
            match event {
                MonitorEvent::Position(_) => heard += 1,
            }
        }
        log!(ctx, HI, "Node {} sent {heard} positions", self.receiver);
    }
}
