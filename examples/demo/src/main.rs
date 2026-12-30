use std::path::PathBuf;
use std::time::Duration;

use keel_console::Console;
use keel_core::prelude::*;
use keel_demo::iim::Iim;
use keel_demo::septentrio::Septentrio;
use keel_demo::web::Web;
use keel_health::Health;
use keel_recorder::Recorder;
use keel_saver::Saver;
use keel_stream::Serial;

const PAGES: &[(&str, &str)] = &[("/", include_str!("../web/index.html"))];

/// ID 0 can't send, and it hears everything.
const RECORDER: NodeId = 0;
const HEALTH: NodeId = 4;
const SAVER: NodeId = 5;
const WEB: NodeId = 6;
const CONSOLE: NodeId = 7;
const GNSS: NodeId = 8;
const IMU: NodeId = 9;
const GNSS_PORT: NodeId = 10;
const IMU_PORT: NodeId = 11;

fn main() {
    // Each spawn names an instance, gives it a node ID, and registers everything it declares.
    let mut system = System::new(Clock::os());
    // These first, so they don't miss anything.
    let console = system.spawn("console", CONSOLE, Console { prompt: Some("keel"), keep: 1000 });
    system.spawn("web", WEB, Web { port: 8080, pages: PAGES, console });
    system.spawn("recorder", RECORDER, Recorder { dir: "recordings".into() });
    system.spawn("saver", SAVER, Saver { store: PathBuf::from("params.txt") });
    system.spawn("health", HEALTH, Health { period: Duration::from_secs(1) });
    // Each device does nothing until its port is set: `param set gnss_port.path /dev/cu.usbmodem1`.
    system.spawn("gnss", GNSS, Septentrio { port: GNSS_PORT });
    system.spawn("gnss_port", GNSS_PORT, Serial { to: GNSS });
    system.spawn("imu", IMU, Iim { port: IMU_PORT });
    system.spawn("imu_port", IMU_PORT, Serial { to: IMU }.with(|params| params.baud = 921_600));

    system.wait();
    system.shutdown();
}
