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

const PAGES: &[(&str, &str)] = &[("/", include_str!("../web/index.html"))];

fn main() {
    // Each spawn names an instance, gives it a node ID, and registers everything it declares.
    let mut system = System::new(Clock::os());
    // These first, so they don't miss anything.
    let console = system.spawn("console", 7, Console { prompt: Some("keel"), keep: 1000 });
    system.spawn("web", 6, Web { port: 8080, pages: PAGES, console });
    // ID 0 can't send, and it only listens.
    system.spawn("recorder", 0, Recorder { dir: "recordings".into() });
    system.spawn("saver", 5, Saver { store: PathBuf::from("params.txt") });
    system.spawn("health", 4, Health { period: Duration::from_secs(1) });
    // Each does nothing until its port is set: `param set gnss.port /dev/cu.usbmodem1`.
    system.spawn("gnss", 8, Septentrio);
    system.spawn("imu", 9, Iim);

    system.wait();
    system.shutdown();
}
