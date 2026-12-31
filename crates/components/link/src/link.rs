//! The component.

use keel_core::commands::COMMANDS;
use keel_core::hub::InstanceStopped;
use keel_core::prelude::*;
use keel_core::schema::Schema;
use keel_stream::{StreamBytes, StreamStatus};
use keel_support::latest::LatestTlm;

events! {
    pub enum LinkEvent {
        /// Something for the other side: a message, a line of the log, or telemetry.
        Sent(Msg) from Link.send,
        /// A packet from the other side.
        Arrived(StreamBytes) from Link.port,
        Port(StreamStatus) from Link.port,
        Stopped(InstanceStopped) from bus,
    }
}

/// Forwards messages between two computers that both run this. What one lists in `send`, the other lists
/// in `receive`, or it's dropped there.
///
/// What arrives is sent to everyone on this side, from this link's ID. So a component can hear the
/// other side's with `There(Position) from Map.link`, and this side's with `from Map.gnss`.
///
/// It sends what those nodes send to everyone, or to the link itself. So a component that sends to one
/// node, and gets an answer, can do that with the other side if it's given the link's ID instead.
///
/// With `subscribe::<LogPacket>()` it sends the log, and with `subscribe::<PingerTlm>()` that telemetry. On
/// the other side it's part of the log and telemetry too, and still says whose it is and from when.
/// Nothing that the link's own port sends is forwarded.
///
/// Telemetry is sent each time it changes, and the latest again when the port opens.
///
/// Messages can get lost on the way, and those sent while the port is closed are. Nothing is encrypted or
/// signed, so whoever can reach the port can read and fake them.
///
/// Spawn it before its port, or it misses that the port opened.
pub struct Link {
    /// The node with the port. It must send and receive whole packets, as `Udp` does.
    pub port: NodeId,
    /// What to send to the other side. Not `subscribe::<Msg>()`: that would be its own packets too.
    pub send: Vec<Subscription>,
    /// The types to take from the other side: `PingMsg::SCHEMA`. Not commands: a link can't tell who sent
    /// them.
    pub receive: Vec<Schema>,
}

impl Component for Link {
    type Event = LinkEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        if self.send.iter().any(Subscription::is_from_all) {
            log!(ctx, FATAL, "Can't send every `Msg`: list the types");
            return;
        }
        if let Some(schema) = self.receive.iter().find(|schema| !can_receive(schema)) {
            log!(ctx, FATAL, "Can't receive {}: only messages, telemetry, and the log", schema.name);
            return;
        }
        let mut open = false;
        let mut latest = LatestTlm::default();

        while let Some(event) = ctx.next().await {
            match event {
                // If the port logs or counts what it sends, sending that would make it do so again.
                LinkEvent::Sent(message) if message.src == self.port => {}
                LinkEvent::Sent(message) => {
                    if open {
                        send!(ctx, self.port, StreamBytes { data: message.to_bytes() });
                    }
                    if message.is_tlm() {
                        latest.add(message);
                    }
                }
                LinkEvent::Arrived(StreamBytes { data }) => ctx.bus.pass_on(&data, &self.receive),
                LinkEvent::Port(StreamStatus { open: now_open }) => {
                    if now_open && !open {
                        for tlm in latest.since(0) {
                            send!(ctx, self.port, StreamBytes { data: tlm.to_bytes() });
                        }
                    }
                    open = now_open;
                }
                LinkEvent::Stopped(InstanceStopped { id }) => open &= id != self.port,
            }
        }
    }
}

/// Not commands, or what only keel sends.
fn can_receive(schema: &Schema) -> bool {
    schema.kind < COMMANDS || *schema == LogPacket::SCHEMA
}
