//! Params that survive a restart.

use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use keel_core::prelude::*;
use keel_ping_pong::pinger::Pinger;
use keel_ping_pong::ponger::Ponger;
use keel_saver::Saver;
use keel_testing::Operator;

fn temp_file(name: &str) -> PathBuf {
    std::env::temp_dir().join(format!("keel-{name}-{}.txt", std::process::id()))
}

/// The pinger starts before the saver, and the ponger after.
fn start(path: &Path) -> (System, Operator) {
    let mut system = System::new(Clock::os());
    let operator = Operator::spawn(&mut system);
    system.spawn("pinger", 2, Pinger { ponger: 1 });
    system.spawn("saver", 3, Saver { store: path.to_path_buf() });
    system.spawn("ponger", 1, Ponger);
    (system, operator)
}

fn wait_until(what: &str, check: impl Fn() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < Duration::from_secs(5), "never happened: {what}");
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn params_survive_a_restart() {
    let path = temp_file("saver");
    let (system, operator) = start(&path);
    operator.run("param set pinger.interval_ms 50");
    operator.run("param set pinger.interval_ms 60");
    operator.run("param set ponger.step 7");
    // Straight away: a change made just before quitting must be saved too.
    system.shutdown();
    let saved = "pinger.interval_ms = 60\nponger.step = 7\n";
    assert_eq!(fs::read_to_string(&path).unwrap(), saved);

    let (system, operator) = start(&path);
    wait_until("pinger restored", || operator.param("pinger.interval_ms") == "60");
    wait_until("ponger restored", || operator.param("ponger.step") == "7");
    assert_eq!(operator.param("pinger.max_pings"), "0");
    operator.run("saver clear");
    system.shutdown();
    assert_eq!(fs::read_to_string(&path).unwrap(), "");
    fs::remove_file(&path).unwrap();
}

#[test]
fn bad_values_are_reported_and_bad_files_are_left_alone() {
    let path = temp_file("saver-bad");
    let warned = |operator: &Operator, source: &str, text: &str| {
        let lines = operator.show(source);
        lines.iter().any(|l| l.contains("WARN") && l.contains(text))
    };

    // A value that is no longer allowed, and a component that is no longer there.
    fs::write(&path, "gone.x = 1\nponger.step = 999\n").unwrap();
    let (system, operator) = start(&path);
    wait_until("warning", || warned(&operator, "saver", "Saved ponger.step = 999 not used"));
    assert_eq!(operator.param("ponger.step"), "1");
    operator.run("param set ponger.step 2");
    system.shutdown();
    assert_eq!(fs::read_to_string(&path).unwrap(), "gone.x = 1\nponger.step = 2\n");

    fs::write(&path, "not a param\n").unwrap();
    let (system, operator) = start(&path);
    wait_until("warning", || warned(&operator, "saver", "not saving"));
    operator.run("param set ponger.step 3");
    system.shutdown();
    assert_eq!(fs::read_to_string(&path).unwrap(), "not a param\n");
    fs::remove_file(&path).unwrap();
}
