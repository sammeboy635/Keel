//! Who hears a message, and passing them on to another program.

use std::sync::mpsc;

use keel_core::hub::Hub;
use keel_core::prelude::*;
use keel_core::schema::Group;

messages! {
    9 Note { 1 n: u32 }
}

telemetry! {
    struct NoteTlm {
        notes: u32 => "Notes sent",
    }
}

events! {
    enum LinkEvent {}
}

/// Passes on what arrived from another program.
struct Link(Vec<u8>);

impl Component for Link {
    type Event = LinkEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, ctx: Context<Self>) {
        ctx.pass_on(&self.0, &[NoteTlm::SCHEMA, Note::SCHEMA, LogPacket::SCHEMA]);
    }
}

/// What everyone hears if `data` arrives from another program.
fn passed_on(data: &[u8]) -> Vec<Msg> {
    let mut system = System::new(Clock::os());
    let heard = system.tap();
    system.spawn("link", 5, Link(data.to_vec()));
    system.shutdown();
    // Not that the link started and stopped.
    heard.iter().filter(|message| message.schema.group != Group::Keel).collect()
}

#[test]
fn messages_reach_another_program() {
    let hub = Hub::new(Clock::os());
    let (tx, sent) = mpsc::channel();
    hub.listen(ALL_NODES, &subscribe::<Msg>(), move |item| tx.send(item.clone()).is_ok());
    hub.send(1, ALL_NODES, &Note { n: 7 });
    hub.send(1, ALL_NODES, &LogPacket { severity: Severity::WARN, message: "Hot".to_string() });
    hub.stop();
    let sent: Vec<_> = sent.try_iter().collect();

    let [note] = &passed_on(&sent[0].to_bytes())[..] else { panic!() };
    assert_eq!((note.src, note.dst), (5, ALL_NODES), "a message is the link's");
    assert_eq!(note.decode(), Some(Note { n: 7 }));

    let [line] = &passed_on(&sent[1].to_bytes())[..] else { panic!() };
    assert_eq!((line.at, line.src, line.origin), (sent[1].at, 5, Some(1)));
    assert_eq!(line.decode::<LogPacket>().unwrap().message, "Hot");

    assert!(passed_on(&[]).is_empty(), "a log line without a name");
    assert!(passed_on(&[0x08, 8]).is_empty(), "an unknown type");
    assert!(passed_on(&[0x08, 9, 0x12, 1, 0xFF]).is_empty(), "malformed contents");
}

#[test]
fn addressing_rules() {
    let hub = Hub::new(Clock::os());
    let (tx, recorded) = mpsc::channel();
    hub.listen(ALL_NODES, &subscribe::<Msg>(), move |item| tx.send(item.clone()).is_ok());
    let inboxes = [1, 2, 3].map(|id| {
        let (tx, rx) = mpsc::channel();
        hub.listen(id, &subscribe::<Note>(), move |message| tx.send(message.clone()).is_ok());
        rx
    });

    assert!(hub.send(2, 1, &Note { n: 10 }));
    assert!(hub.send(2, ALL_NODES, &Note { n: 20 }));
    assert!(hub.send(2, 77, &Note { n: 30 }));
    hub.stop();

    let heard = inboxes.map(|rx| {
        rx.try_iter()
            .map(|m| m.decode::<Note>().unwrap().n)
            .collect::<Vec<_>>()
    });
    assert_eq!(heard[0], [10, 20], "a node hears its own ID and broadcasts");
    assert!(
        heard[1].is_empty(),
        "the sender doesn't hear its own broadcast"
    );
    assert_eq!(heard[2], [20]);

    let warnings = recorded.iter().filter(|item| item.src == ALL_NODES);
    let warnings: Vec<_> = warnings.map(|w| LogPacket::decode(&w.payload).unwrap()).collect();
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].message, "No node 77 (Note from node 2)");
}
