use keel_core::params::ParamChange;
use keel_core::prelude::*;

use crate::receiver::GnssPosition;

params! {
    pub struct NavigatorParams {
        gnss: u32 = 1 => "Node ID of the GNSS receiver to use (0 = all of them)",
    }
}

events! {
    pub enum NavigatorEvent {
        /// The receiver in use knows where we are. The other one's positions never get here.
        Position(GnssPosition) from NavigatorParams.gnss,
        /// Someone set one of its params.
        ReceiverChanged(ParamChange) from NavigatorParams.gnss,
        /// We were told to use another one.
        Switched on NavigatorParams.gnss,
    }
}

/// Uses the positions of one receiver, which can be switched while it runs.
pub struct Navigator;

impl Component for Navigator {
    type Event = NavigatorEvent;
    type Params = NavigatorParams;
    type Tlm = ();

    async fn run(self, mut rx: Inbox<Self>, ctx: Context<Self>) {
        while let Some(event) = rx.next().await {
            match event {
                NavigatorEvent::Position(at) => {
                    log!(ctx, HI, "At {}, {} says {}", at.latitude_deg, at.longitude_deg, at.source);
                }
                NavigatorEvent::ReceiverChanged(change) => {
                    log!(ctx, HI, "{} changed: {} = {}", change.source, change.name, change.value);
                }
                NavigatorEvent::Switched => {
                    log!(ctx, HI, "Now using node {}", ctx.params().gnss);
                }
            }
        }
    }
}
