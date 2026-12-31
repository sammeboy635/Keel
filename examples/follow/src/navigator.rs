use keel_core::params::ParamChange;
use keel_core::prelude::*;

use crate::receiver::GnssPosition;

params! {
    pub struct NavigatorParams {
        gnss: u32 = 0 => "Node ID of the GNSS receiver to use (0 = all of them)",
    }
}

events! {
    pub enum NavigatorEvent {
        /// The receiver in use knows where we are. The other one's positions never get here.
        Position(Msg<GnssPosition>) from NavigatorParams.gnss,
        /// Someone set one of its params.
        ReceiverChanged(Msg<ParamChange>) from NavigatorParams.gnss,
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

    async fn run(self, mut ctx: Context<Self>) {
        while let Some(event) = ctx.next().await {
            match event {
                NavigatorEvent::Position(at) => {
                    log!(ctx, HI, "At {}, {} says node {}", at.latitude_deg, at.longitude_deg, at.src);
                }
                NavigatorEvent::ReceiverChanged(change) => {
                    log!(ctx, HI, "Node {} changed: {} = {}", change.src, change.name, change.value);
                }
                NavigatorEvent::Switched => {
                    log!(ctx, HI, "Now using node {}", ctx.params().gnss);
                }
            }
        }
    }
}
