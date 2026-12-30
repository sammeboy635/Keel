//! Publishes acceleration and rotation from a TDK InvenSense IIM-46234 or IIM-46230 IMU.

use std::fs::File;
use std::io;
use std::time::Duration;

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

telemetry! {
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
        PortChanged on IimParams.port,
        BaudChanged on IimParams.baud,
        /// Something the IMU is told during setup has changed.
        SetupChanged on IimParams.{rate_div, pps_sync},
        /// The IMU sent a sample or an answer.
        Packet(IimFrame),
        /// Reading failed, so no more packets will come.
        Stopped,
        /// Time to open the port, or to check that packets are arriving.
        Check every serial::CHECK_EVERY,
        /// Time to send the IMU a command.
        Send(Command),
    }
}

/// Something to send the IMU.
pub struct Command {
    /// What it does, for when it's refused.
    name: &'static str,
    bytes: Vec<u8>,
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

    async fn run(self, mut ctx: Context<Self>) {
        let mut state = IimState::new(&mut ctx);

        while let Some(event) = ctx.next().await {
            match event {
                IimEvent::Packet(packet) => state.packet(packet, &mut ctx),
                IimEvent::Check => state.check(&mut ctx),
                IimEvent::Send(command) => state.send(command, &mut ctx),
                IimEvent::PortChanged | IimEvent::Stopped => state.disconnect(&mut ctx),
                IimEvent::BaudChanged => state.baud_changed(&mut ctx),
                IimEvent::SetupChanged => state.setup_changed(&mut ctx),
                IimEvent::Cmd(IimCmd::Restart) => state.restart(&mut ctx),
            }
            state.show_status(&mut ctx);
        }
        state.stop_streaming();
    }
}

/// What `Iim` keeps while it runs, with a method for each event.
struct IimState {
    link: SerialLink,
    /// Sends the commands that set the IMU up.
    setup: Sequence,
    /// The latest command, for when it's refused.
    last_sent: &'static str,
    samples: Samples,
}

impl IimState {
    fn new(ctx: &mut Context<Iim>) -> Self {
        Self {
            link: SerialLink::new(),
            setup: ctx.sequence(),
            last_sent: "",
            samples: Samples::default(),
        }
    }

    fn packet(&mut self, packet: IimFrame, ctx: &mut Context<Iim>) {
        if !self.link.received(ctx.now()) {
            return;
        }
        match packet {
            IimFrame::DataStream(data) => {
                let sample = sample(&data);
                send!(ctx, ALL_NODES, sample);
                tlm!(ctx, unreliable = !sample.reliable);
                self.samples.add(sample, data.sample_counter);
            }
            IimFrame::GetVersion(version) => {
                let firmware = format!("{}.{}", version.major, version.minor);
                tlm!(ctx, firmware = firmware);
            }
            IimFrame::Ack(ack) if ack.error_code != IimAckError::Success => {
                let name = self.last_sent;
                log!(ctx, WARN, "The IMU refused {name} ({:?}): {:?}", ack.cmd_type, ack.error_code);
            }
            _ => {}
        }
    }

    /// Opens the port if it isn't open, and sets the IMU up if it's new or has gone silent.
    fn check(&mut self, ctx: &mut Context<Iim>) {
        let IimParams { port, baud, .. } = ctx.params();
        let opened = self.link.check(&port, baud, ctx.now(), |input| {
            ctx.source(read_packets(input), IimEvent::Stopped)
        });
        let silent = matches!(self.link.status(), Status::Silent);
        if opened || (silent && !ctx.is_playing(&self.setup)) {
            self.set_up(ctx);
        }
        self.samples.show(ctx);
    }

    fn send(&mut self, Command { name, bytes }: Command, ctx: &mut Context<Iim>) {
        self.samples.interrupted();
        self.last_sent = name;
        if let Err(error) = self.link.write(&bytes) {
            ctx.cancel(&self.setup);
            log!(ctx, WARN, "Can't send {name}: {error}");
        }
    }

    /// The next `check` connects again.
    fn disconnect(&mut self, ctx: &mut Context<Iim>) {
        self.link.close();
        ctx.cancel(&self.setup);
    }

    fn baud_changed(&mut self, ctx: &mut Context<Iim>) {
        if let Err(error) = self.link.set_baud(ctx.params().baud, ctx.now()) {
            log!(ctx, WARN, "Can't change the baud rate: {error}");
        }
        self.setup_changed(ctx);
    }

    fn setup_changed(&self, ctx: &mut Context<Iim>) {
        if self.link.is_open() {
            self.set_up(ctx);
        }
    }

    fn restart(&mut self, ctx: &mut Context<Iim>) {
        if self.link.is_open() {
            self.set_up(ctx);
        } else {
            log!(ctx, WARN, "Can't restart: not connected");
        }
    }

    /// Starts sending the setup commands, from the first.
    fn set_up(&self, ctx: &mut Context<Iim>) {
        ctx.play(&self.setup, setup_commands(&ctx.params()));
    }

    fn show_status(&self, ctx: &mut Context<Iim>) {
        tlm!(ctx, sensor = self.link.status().to_string());
    }

    fn stop_streaming(&mut self) {
        // Fails if it isn't connected, and then there's nothing to stop.
        let _ = self.link.write(&simple(IimCmdType::StopStreaming));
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

/// Sets the IMU up. It needs a pause after each command.
fn setup_commands(params: &IimParams) -> Timetable<IimEvent> {
    let send = |name, bytes| IimEvent::Send(Command { name, bytes });
    let divisor = (params.rate_div as u16).to_be_bytes();
    timetable! {
        // While it's streaming, it ignores the others.
        0 ms => send("stop", simple(IimCmdType::StopStreaming)),
        100 ms => send("get version", simple(IimCmdType::GetVersion)),
        150 ms => send("rate_div", register(IimReg0::SampleRateDiv, &divisor)),
        200 ms => send("fields", register(IimReg0::SelectOutData, &[FIELDS])),
        250 ms => send("pps_sync", register(IimReg0::SyncConfig, &[params.pps_sync.into()])),
        300 ms => send("start", simple(IimCmdType::StartStreaming)),
    }
}

fn simple(command: IimCmdType) -> Vec<u8> {
    padded(IimSimpleCmd::new(command).encode())
}

fn register(register: IimReg0, value: &[u8]) -> Vec<u8> {
    let command = IimWriteUserRegisterCmd::new(register.address(), IimPage::Config as u8, value);
    padded(command.encode())
}

fn padded(mut command: Vec<u8>) -> Vec<u8> {
    command.resize(command.len().max(COMMAND_SIZE), 0);
    command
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
    shown: (Duration, u32),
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

    /// Call this when a command may stop the samples, so the gap doesn't count as missed ones.
    fn interrupted(&mut self) {
        self.last_counter = None;
    }

    /// Updates telemetry.
    fn show(&mut self, ctx: &mut Context<Iim>) {
        let rate_hz = self.rate_hz(ctx.now());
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
    fn rate_hz(&mut self, now: Duration) -> f64 {
        let (then, count) = std::mem::replace(&mut self.shown, (now, self.count));
        let seconds = now.saturating_sub(then).max(Duration::from_micros(1)).as_secs_f64();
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
        let mut samples = Samples { shown: (Duration::from_secs(1), 0), count: 100, ..Default::default() };
        assert_eq!(samples.rate_hz(Duration::from_millis(1_500)), 200.0);
        assert_eq!(samples.rate_hz(Duration::from_millis(2_500)), 0.0);
    }

    #[test]
    fn setup_stops_first_and_starts_last() {
        let commands: Vec<Vec<u8>> = setup_commands(&IimParams::default())
            .into_iter()
            .map(|(_, event)| match event {
                IimEvent::Send(command) => command.bytes,
                _ => unreachable!("only commands"),
            })
            .collect();
        let kinds: Vec<u8> = commands.iter().map(|bytes| bytes[3]).collect();
        assert_eq!(kinds, [0x28, 0x20, 0x12, 0x12, 0x12, 0x27]);
        // Rate divisor 5, big-endian, to register 0x1A on page 0.
        assert_eq!(commands[2][5..10], [2, 0x1A, 0, 0, 5]);
        assert!(commands.iter().all(|bytes| bytes.len() == COMMAND_SIZE));
    }
}
