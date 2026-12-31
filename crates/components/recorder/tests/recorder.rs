//! Records a short run and reads the MCAP file back.

use std::fs;
use std::time::Duration;

use keel_core::prelude::*;
use keel_ping_pong::messages::{PingMsg, PongMsg};
use keel_ping_pong::pinger::{Pinger, PingerCmd};
use keel_ping_pong::ponger::{Ponger, PongerCmd};
use keel_recorder::{Recorder, RecorderCmd};
use keel_saver::Saver;
use keel_testing::Operator;

events! {
    enum LastWordsEvent {
        Heard(Msg) to self,
    }
}

/// Logs a line while shutting down.
struct LastWords;

impl Component for LastWords {
    type Event = LastWordsEvent;
    type Params = ();
    type Tlm = ();

    async fn run(self, mut ctx: Context<Self>) {
        while ctx.next().await.is_some() {}
        log!(ctx, HI, "Goodbye");
    }
}

/// Topic and payload of each message.
fn read(file: &[u8]) -> Vec<(String, Vec<u8>)> {
    const MAGIC: &[u8] = b"\x89MCAP0\r\n";
    let mut rest = file.strip_prefix(MAGIC).unwrap().strip_suffix(MAGIC).unwrap();
    let mut topics = vec![String::new()];
    let mut messages = Vec::new();
    while !rest.is_empty() {
        let len = u64::from_le_bytes(rest[1..9].try_into().unwrap()) as usize;
        let (op, body) = (rest[0], &rest[9..9 + len]);
        match op {
            4 => {
                let len = u32::from_le_bytes(body[4..8].try_into().unwrap()) as usize;
                topics.push(String::from_utf8(body[8..8 + len].to_vec()).unwrap());
            }
            5 => messages.push((topics[body[0] as usize].clone(), body[22..].to_vec())),
            _ => {}
        }
        rest = &rest[9 + len..];
    }
    messages
}

#[test]
fn records_messages_tlm_and_log_until_the_end() {
    let dir = std::env::temp_dir().join(format!("keel-recorder-{}", std::process::id()));
    let mut system = System::new(Clock::os());
    let record = vec![subscribe::<Msg>()];
    let recorder = system.spawn("recorder", 4, Recorder { dir: dir.clone(), record });
    system.send(recorder.id, RecorderCmd::Start);
    let ponger = system.spawn("ponger", 1, Ponger);
    let pinger = system.spawn("pinger", 2, Pinger { ponger: ponger.id });
    system.spawn("last_words", 3, LastWords);
    system.send(ponger.id, PongerCmd::Start);
    system.send(pinger.id, PingerCmd::Send { count: 41 });
    std::thread::sleep(Duration::from_millis(100));
    system.shutdown();

    let files: Vec<_> = fs::read_dir(&dir).unwrap().map(|f| f.unwrap().path()).collect();
    assert_eq!(files.len(), 1);
    let messages = read(&fs::read(&files[0]).unwrap());
    fs::remove_dir_all(&dir).unwrap();
    let on = |topic: &str| -> Vec<&[u8]> {
        messages.iter().filter(|(t, _)| t == topic).map(|(_, m)| m.as_slice()).collect()
    };

    assert_eq!(on("/pinger/PingMsg").len(), 1);
    assert_eq!(PingMsg::decode(on("/pinger/PingMsg")[0]).unwrap().count, 41);
    assert_eq!(PongMsg::decode(on("/ponger/PongMsg")[0]).unwrap().count, 42);
    // sent, received, last_pong, then how long it took; the others are 0, so they aren't sent.
    let last = on("/pinger/tlm").last().unwrap().to_vec();
    assert!(last.starts_with(&[0x18, 1, 0x28, 1, 0x30, 42]));
    let log: Vec<LogPacket> = messages
        .iter()
        .filter(|(topic, _)| topic.ends_with("/log"))
        .map(|(_, m)| LogPacket::decode(m).unwrap())
        .collect();
    for text in ["Replying to pings: true", "Sent ping #1", "Goodbye"] {
        assert_eq!(log.iter().filter(|l| l.message == text).count(), 1, "{text}");
    }
}

/// Runs `during` with a recorder whose saved `enabled` param is `enabled`, then returns how
/// often the ponger was started in each file.
fn ponger_starts(enabled: bool, during: impl Fn(&dyn Fn(&str))) -> Vec<usize> {
    let dir = std::env::temp_dir().join(format!("keel-{enabled}-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let params = dir.join("params.txt");
    fs::write(&params, format!("recorder.enabled = {enabled}\n")).unwrap();
    let mut system = System::new(Clock::os());
    let operator = Operator::spawn(&mut system);
    let record = vec![subscribe::<Msg>()];
    system.spawn("recorder", 3, Recorder { dir: dir.join("files"), record });
    system.spawn("saver", 2, Saver { store: params });
    system.spawn("ponger", 1, Ponger);
    during(&|line| {
        operator.run(line);
        // Time to finish, and for each file to get its own name.
        std::thread::sleep(Duration::from_millis(20));
    });
    system.shutdown();

    let files = fs::read_dir(dir.join("files")).into_iter().flatten();
    let mut files: Vec<_> = files.map(|f| f.unwrap().path()).collect();
    files.sort();
    let count = |file| {
        let messages = read(&fs::read(file).unwrap());
        let log = messages.iter().filter(|(topic, _)| topic == "/ponger/log");
        let texts = log.map(|(_, m)| LogPacket::decode(m).unwrap().message);
        texts.filter(|text| text == "Replying to pings: true").count()
    };
    let starts = files.into_iter().map(count).collect();
    fs::remove_dir_all(&dir).unwrap();
    starts
}

/// Longer than the recorder takes to decide whether to record.
const DECIDED: Duration = Duration::from_millis(500);

#[test]
fn records_from_startup_if_enabled() {
    let starts = ponger_starts(true, |run| {
        // Before it's decided, so this has to be held.
        run("ponger start");
        run("ponger stop");
        std::thread::sleep(DECIDED);
        // Only matters at the next startup.
        run("param set recorder.enabled off");
        run("ponger start");
        run("ponger stop");
        run("recorder new_file");
        run("ponger start");
        run("ponger stop");
        run("recorder stop");
        run("ponger start");
    });
    assert_eq!(starts, [2, 1]);
}

#[test]
fn disabled_makes_no_file_until_started() {
    let nothing = ponger_starts(false, |run| {
        run("ponger start");
        std::thread::sleep(DECIDED);
        run("param set recorder.enabled on");
    });
    assert!(nothing.is_empty());

    let started = ponger_starts(false, |run| {
        std::thread::sleep(DECIDED);
        run("recorder start");
        run("recorder start");
        run("ponger start");
    });
    assert_eq!(started, [1]);
}
