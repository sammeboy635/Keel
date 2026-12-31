use std::path::PathBuf;

use keel_console::{Console, Terminal};
use keel_core::prelude::*;
use keel_demo::iim::Iim;
use keel_demo::septentrio::Septentrio;
use keel_demo::web::Web;
use keel_health::Health;
use keel_recorder::Recorder;
use keel_saver::Saver;
use keel_stream::Serial;

const PAGES: &[(&str, &str)] = &[("/", include_str!("../web/index.html"))];

nodes! {
    CONSOLE,
    TERMINAL,
    WEB,
    RECORDER,
    SAVER,
    HEALTH,
    GNSS,
    GNSS_PORT,
    IMU,
    IMU_PORT,
}

fn main() {
    // Each spawn names an instance, gives it a node ID, and registers everything it declares.
    let mut system = System::new(Clock::os());
    
    let record = vec![subscribe::<Msg>()];

    // These first, so they don't miss anything.
    system.spawn("console", CONSOLE, Console { keep: 1000 });
    system.spawn("terminal", TERMINAL, Terminal { prompt: "keel", console: CONSOLE });
    system.spawn("web", WEB, Web { port: 8080, pages: PAGES, console: CONSOLE });
    system.spawn("recorder", RECORDER, Recorder { dir: "recordings".into(), record });
    system.spawn("saver", SAVER, Saver { store: PathBuf::from("params.txt") });
    system.spawn("health", HEALTH, Health);
    // Each device does nothing until its port is set: `param set gnss_port.path /dev/cu.usbmodem1`.
    system.spawn("gnss", GNSS, Septentrio { port: GNSS_PORT });
    system.spawn("gnss_port", GNSS_PORT, Serial { to: GNSS });
    system.spawn("imu", IMU, Iim { port: IMU_PORT });
    system.spawn("imu_port", IMU_PORT, Serial { to: IMU }.with(|params| params.baud = 921_600));

    system.wait();
    system.shutdown();
}
