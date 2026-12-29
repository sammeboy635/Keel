use keel_core::prelude::*;

messages! {
    /// Where the vehicle is.
    1 GnssPosition { 1 latitude_deg: f64, 2 longitude_deg: f64 }
}

params! {
    pub struct ReceiverParams {
        period_ms: u32 = 500, 50..=10_000 => "Milliseconds between positions",
    }
}

events! {
    pub enum ReceiverEvent {
        Measure every ReceiverParams.period_ms ms,
    }
}

/// A pretend GNSS receiver. It sends its position to everyone, and doesn't know who listens.
pub struct Receiver {
    pub latitude_deg: f64,
    pub longitude_deg: f64,
}

impl Component for Receiver {
    type Event = ReceiverEvent;
    type Params = ReceiverParams;
    type Tlm = ();

    fn run(self, rx: Inbox<Self>, ctx: Context<Self>) {
        let position = GnssPosition {
            latitude_deg: self.latitude_deg,
            longitude_deg: self.longitude_deg,
        };
        for event in rx {
            match event {
                ReceiverEvent::Measure => {
                    log!(ctx, LO, "Sent a position");
                    ctx.bus.send(ALL_NODES, &position);
                }
            }
        }
    }
}
