//! Publishes acceleration and rotation from a TDK InvenSense IIM-46234 or IIM-46230 IMU.

use std::fs::File;
use std::io;
use std::time::Duration;
use std::vec::IntoIter;

use invensense_iim4623x::{
    AccelStatus, GyroStatus, IimAckError, IimCmdType, IimDataStream, IimFrame, IimFrameReader,
    IimPage, IimReg0, IimSimpleCmd, IimWriteUserRegisterCmd, SelectOutField,
};

use keel_core::prelude::*;
use crate::messages::ImuSample;
use crate::serial::{self, SerialLink, Status};

/// What the IMU puts in each sample.
const FIELDS: u8 =
    SelectOutField::Accel as u8 | SelectOutField::Gyro as u8 | SelectOutField::Temperature as u8;
/// Commands shorter than this are filled up with zeros. Otherwise the IMU takes the start of the
/// next one as part of them.
const COMMAND_SIZE: usize = 20;
/// Standard gravity, in m/s².
const G: f64 = 9.80665;

params! {
    pub struct IimParams {
        port: String = String::new() => "Serial port, such as /dev/ttyUSB0 (empty = not connected)",
        baud: u32 = 921_600, 4_800..=4_000_000 => "Speed of the serial port, the same as the IMU's",
        rate_div: u32 = 5, 1..=100 => "Samples per second are 1000 divided by this",
        pps_sync: bool = true => "Correct the IMU's clock with its PPS input, if that's connected",
    }
}

tlm! {
    pub struct IimTlm {
        sensor: String, HI "Sensor: {sensor}" => "What the connection to the IMU is doing",
        firmware: String, HI "Firmware {firmware}" => "The IMU's firmware version",
        unreliable: bool, WARN "Unreliable: {unreliable}" => "The IMU says not to trust its samples",
        rate_hz: f64 => "Samples received per second, measured",
        samples: u32 => "Samples received",
        missed: u32 => "Samples the IMU sent that didn't arrive",
        accel_x: f64 => "Latest acceleration, in m/s2",
        accel_y: f64 => "Latest acceleration, in m/s2",
        accel_z: f64 => "Latest acceleration, in m/s2",
        gyro_x: f64 => "Latest rotation, in rad/s",
        gyro_y: f64 => "Latest rotation, in rad/s",
        gyro_z: f64 => "Latest rotation, in rad/s",
        temperature_c: f64 => "Latest temperature inside the IMU",
    }
}

commands! {
    pub enum IimCmd {
        1 Restart => "Set the IMU up again and restart its samples",
    }
}

events! {
    pub enum IimEvent {
        Cmd(IimCmd),
        ParamChanged(&'static str),
        /// The IMU sent a sample or an answer.
        Packet(IimFrame),
        /// Reading failed, so no more packets will come.
        Stopped,
        /// Time to open the port, or to check that packets are arriving.
        Check,
        /// Time to send the next setup command.
        Setup,
    }
}

/// Sets the IMU up and broadcasts each sample as an `ImuSample`.
///
/// The IMU is silent until told to stream, and forgets that when it loses power, so it's set up
/// again whenever the port opens or the samples stop.
pub struct Iim;

impl Component for Iim {
    type Event = IimEvent;
    type Params = IimParams;
    type Tlm = IimTlm;

    fn run(self, rx: Inbox<Self>, mut ctx: Context<Self>) {
        let check = ctx.timer(|| IimEvent::Check);
        check.start(serial::CHECK_EVERY);
        let mut link = SerialLink::new();
        let mut setup = Setup::new(ctx.timer(|| IimEvent::Setup));
        let mut samples = Samples::default();

        for event in rx {
            match event {
                IimEvent::Packet(packet) => {
                    if link.received(ctx.now_us()) {
                        handle_packet(packet, setup.last, &mut samples, &mut ctx);
                    }
                }
                IimEvent::Check => {
                    let IimParams { port, baud, .. } = ctx.params();
                    let opened = link.check(&port, baud, ctx.now_us(), |input| {
                        ctx.source(read_packets(input), IimEvent::Stopped)
                    });
                    let silent = matches!(link.status(), Status::Silent);
                    if opened || (silent && setup.is_done()) {
                        setup.start(&ctx.params());
                    }
                    samples.show(&mut ctx);
                }
                IimEvent::Setup => {
                    // Stopping and starting isn't the same as missing samples.
                    samples.last_counter = None;
                    if let Err(error) = setup.next(&mut link) {
                        log!(ctx, WARN, "Can't set up the IMU: {error}");
                    }
                }
                IimEvent::ParamChanged(IimParams::port) | IimEvent::Stopped => {
                    link.close();
                    setup.cancel();
                }
                IimEvent::ParamChanged(name) => {
                    if name == IimParams::baud {
                        if let Err(error) = link.set_baud(ctx.params().baud, ctx.now_us()) {
                            log!(ctx, WARN, "Can't change the baud rate: {error}");
                        }
                    }
                    if link.is_open() {
                        setup.start(&ctx.params());
                    }
                }
                IimEvent::Cmd(IimCmd::Restart) => {
                    if link.is_open() {
                        setup.start(&ctx.params());
                    } else {
                        log!(ctx, WARN, "Can't restart: not connected");
                    }
                }
            }
            let status = link.status().to_string();
            if ctx.tlm.sensor != status {
                ctx.tlm.update(|t| t.sensor = status);
            }
        }
        // Fails if it isn't connected, and then there's nothing to stop.
        let _ = link.write(&simple(IimCmdType::StopStreaming));
    }
}

/// Waits for the next packet each time it's called. One read can hold part of a packet or several.
fn read_packets(mut port: File) -> impl FnMut() -> io::Result<IimEvent> {
    let mut reader = IimFrameReader::new(FIELDS);
    move || loop {
        if let Some(packet) = reader.next_frame() {
            return Ok(IimEvent::Packet(packet));
        }
        reader.push(&serial::read(&mut port)?);
    }
}

/// Sends the setup commands one at a time, because the IMU needs a pause after each.
struct Setup {
    /// Fires when the next command is due.
    timer: Timer,
    steps: IntoIter<Step>,
    /// What the latest command does, for when it's refused.
    last: &'static str,
}

struct Step {
    name: &'static str,
    command: Vec<u8>,
    /// How long to wait before the next one.
    pause: Duration,
}

impl Setup {
    fn new(timer: Timer) -> Self {
        Self { timer, steps: Vec::new().into_iter(), last: "" }
    }

    /// Starts over from the first command.
    fn start(&mut self, params: &IimParams) {
        self.steps = setup_steps(params).into_iter();
        self.timer.start_once(Duration::ZERO);
    }

    fn cancel(&mut self) {
        self.timer.stop();
        self.steps = Vec::new().into_iter();
    }

    fn is_done(&self) -> bool {
        self.steps.len() == 0
    }

    /// Sends the next command, if there is one.
    fn next(&mut self, link: &mut SerialLink) -> io::Result<()> {
        let Some(Step { name, command, pause }) = self.steps.next() else { return Ok(()) };
        self.last = name;
        if let Err(error) = link.write(&command) {
            self.cancel();
            return Err(error);
        }
        self.timer.start_once(pause);
        Ok(())
    }
}

/// The commands that set the IMU up, in order.
fn setup_steps(params: &IimParams) -> Vec<Step> {
    let step = |name, command, ms| Step { name, command, pause: Duration::from_millis(ms) };
    let divisor = (params.rate_div as u16).to_be_bytes();
    vec![
        // While it's streaming, it ignores the others.
        step("stop", simple(IimCmdType::StopStreaming), 100),
        step("get version", simple(IimCmdType::GetVersion), 50),
        step("rate_div", register(IimReg0::SampleRateDiv, &divisor), 50),
        step("fields", register(IimReg0::SelectOutData, &[FIELDS]), 50),
        step("pps_sync", register(IimReg0::SyncConfig, &[params.pps_sync.into()]), 50),
        step("start", simple(IimCmdType::StartStreaming), 0),
    ]
}

const ENCODES: &str = "a command of fixed size always encodes";

fn simple(command: IimCmdType) -> Vec<u8> {
    padded(IimSimpleCmd::new(command).encode().expect(ENCODES))
}

fn register(register: IimReg0, value: &[u8]) -> Vec<u8> {
    let command = IimWriteUserRegisterCmd::new(register.address(), IimPage::Config as u8, value);
    padded(command.encode().expect(ENCODES))
}

fn padded(mut command: Vec<u8>) -> Vec<u8> {
    command.resize(command.len().max(COMMAND_SIZE), 0);
    command
}

/// `last_step` is the setup command that an answer is for.
fn handle_packet(
    packet: IimFrame,
    last_step: &str,
    samples: &mut Samples,
    ctx: &mut Context<Iim>,
) {
    match packet {
        IimFrame::DataStream(data) => {
            let sample = sample(&data);
            ctx.bus.send(ALL_NODES, &sample);
            let unreliable = !sample.reliable;
            samples.add(sample, data.sample_counter);
            if ctx.tlm.unreliable != unreliable {
                ctx.tlm.update(|t| t.unreliable = unreliable);
            }
        }
        IimFrame::GetVersion(version) => {
            let firmware = format!("{}.{}", version.major, version.minor);
            ctx.tlm.update(|t| t.firmware = firmware);
        }
        IimFrame::Ack(ack) if ack.error_code != IimAckError::Success => {
            log!(ctx, WARN, "The IMU refused {last_step} ({:?}): {:?}", ack.cmd_type, ack.error_code);
        }
        _ => {}
    }
}

fn sample(data: &IimDataStream) -> ImuSample {
    let accel = |g: f32| f64::from(g) * G;
    let gyro = |degrees: f32| f64::from(degrees).to_radians();
    ImuSample {
        device_time_us: data.timestamp_us,
        accel_x: accel(data.accel_x),
        accel_y: accel(data.accel_y),
        accel_z: accel(data.accel_z),
        gyro_x: gyro(data.gyro_x),
        gyro_y: gyro(data.gyro_y),
        gyro_z: gyro(data.gyro_z),
        temperature_c: data.temperature.into(),
        // A warning is only an early one, so the sample still counts.
        reliable: data.status.accel_status != AccelStatus::Unreliable
            && data.status.gyro_status != GyroStatus::Unreliable,
    }
}

/// Counts samples, and keeps the latest for telemetry. That's sent once a second instead of for
/// each sample, which would only repeat what's on the bus.
#[derive(Default)]
struct Samples {
    count: u32,
    missed: u32,
    /// The IMU's own count, from 0 to 255 and around again.
    last_counter: Option<u8>,
    latest: Option<ImuSample>,
    /// When telemetry was last updated, and the count then.
    shown: (Micros, u32),
}

impl Samples {
    fn add(&mut self, sample: ImuSample, counter: u8) {
        if let Some(last) = self.last_counter {
            let gap = counter.wrapping_sub(last).wrapping_sub(1);
            self.missed = self.missed.wrapping_add(gap.into());
        }
        self.last_counter = Some(counter);
        self.count = self.count.wrapping_add(1);
        self.latest = Some(sample);
    }

    /// Updates telemetry, unless the samples have stopped and it already says so.
    fn show(&mut self, ctx: &mut Context<Iim>) {
        let rate_hz = self.rate_hz(ctx.now_us());
        if self.latest.is_none() && ctx.tlm.rate_hz == rate_hz {
            return;
        }
        ctx.tlm.update(|t| {
            t.rate_hz = rate_hz;
            t.samples = self.count;
            t.missed = self.missed;
            if let Some(latest) = self.latest.take() {
                t.accel_x = latest.accel_x;
                t.accel_y = latest.accel_y;
                t.accel_z = latest.accel_z;
                t.gyro_x = latest.gyro_x;
                t.gyro_y = latest.gyro_y;
                t.gyro_z = latest.gyro_z;
                t.temperature_c = latest.temperature_c;
            }
        });
    }

    /// Samples per second since the last call, to one decimal.
    fn rate_hz(&mut self, now_us: Micros) -> f64 {
        let (then_us, count) = std::mem::replace(&mut self.shown, (now_us, self.count));
        let seconds = now_us.since(then_us).max(Duration::from_micros(1)).as_secs_f64();
        let rate = f64::from(self.count.wrapping_sub(count)) / seconds;
        (rate * 10.0).round() / 10.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use invensense_iim4623x::SensorStatus;

    #[test]
    fn samples_are_in_si_units() {
        let data = IimDataStream {
            timestamp_us: 5,
            accel_z: 1.0,
            gyro_x: 180.0,
            temperature: 31.5,
            ..Default::default()
        };
        let sample = sample(&data);
        assert_eq!(sample.device_time_us, 5);
        assert_eq!(sample.accel_z, G);
        assert!((sample.gyro_x - std::f64::consts::PI).abs() < 1e-9);
        assert_eq!(sample.temperature_c, 31.5);
        assert!(sample.reliable);
    }

    #[test]
    fn a_warning_is_still_reliable() {
        let reliable = |accel_status, gyro_status| {
            let status = SensorStatus { accel_status, gyro_status };
            sample(&IimDataStream { status, ..Default::default() }).reliable
        };
        assert!(reliable(AccelStatus::Warning(1), GyroStatus::Warning(1)));
        assert!(!reliable(AccelStatus::Unreliable, GyroStatus::Reliable));
        assert!(!reliable(AccelStatus::Reliable, GyroStatus::Unreliable));
    }

    #[test]
    fn counts_missed_samples_past_the_wrap() {
        let mut samples = Samples::default();
        for counter in [254, 255, 0, 3] {
            samples.add(ImuSample::default(), counter);
        }
        assert_eq!((samples.count, samples.missed), (4, 2));
    }

    #[test]
    fn measures_the_rate_since_the_last_time() {
        let mut samples = Samples { shown: (Micros(1_000_000), 0), count: 100, ..Default::default() };
        assert_eq!(samples.rate_hz(Micros(1_500_000)), 200.0);
        assert_eq!(samples.rate_hz(Micros(2_500_000)), 0.0);
    }

    #[test]
    fn setup_stops_first_and_starts_last() {
        let steps = setup_steps(&IimParams::default());
        let kinds: Vec<u8> = steps.iter().map(|step| step.command[3]).collect();
        assert_eq!(kinds, [0x28, 0x20, 0x12, 0x12, 0x12, 0x27]);
        // Rate divisor 5, big-endian, to register 0x1A on page 0.
        assert_eq!(steps[2].command[5..10], [2, 0x1A, 0, 0, 5]);
        assert!(steps.iter().all(|step| step.command.len() == COMMAND_SIZE));
    }
}
