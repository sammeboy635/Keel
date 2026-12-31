//! The SX1262 radio chip, over SPI. Its commands and registers are in chapters 12 and 13 of its
//! datasheet.

use std::fmt;
use std::thread;
use std::time::{Duration, Instant};

use esp_idf_svc::hal::delay::Ets;
use esp_idf_svc::hal::gpio::{
    Gpio10, Gpio11, Gpio12, Gpio13, Gpio14, Gpio8, Gpio9, Input, Output, PinDriver, Pull,
};
use esp_idf_svc::hal::spi::{
    Operation, SpiConfig, SpiDeviceDriver, SpiDriver, SpiDriverConfig, SPI2,
};
use esp_idf_svc::hal::task::block_on;
use esp_idf_svc::hal::units::FromValueType;
use esp_idf_svc::sys::EspError;

use crate::amplifier::{Amplifier, AmplifierPins, Kind};

/// The most bytes in one packet.
pub const MAX_PACKET: usize = 255;

/// Far longer than any command takes.
const READY_TIMEOUT: Duration = Duration::from_millis(100);

/// The chip counts time in steps of 15.625 µs, so this many of them are a millisecond.
const STEPS_PER_MS: u32 = 64;
/// How long the chip's clock gets to start.
const CLOCK_START: u32 = 5 * STEPS_PER_MS;
/// Longer than the slowest packet, which takes 9 seconds.
const SEND_TIMEOUT: u32 = 12_000 * STEPS_PER_MS;
/// Instead of a timeout: keep receiving, packet after packet.
const RECEIVE_FOREVER: u32 = 0xFF_FFFF;

/// The chip counts frequency in steps of 32 MHz / 2^25.
const CLOCK_HZ: u64 = 32_000_000;
const STEPS_PER_CLOCK: u64 = 1 << 25;

/// Symbols sent before each packet, for receivers to notice it.
const PREAMBLE: u16 = 8;
/// Sent before each packet too. A radio ignores packets with another one. This is the usual one for
/// private networks, as the chip wants it written.
const SYNC_WORD: [u8; 2] = [0x14, 0x24];

mod command {
    pub const CLEAR_EVENTS: u8 = 0x02;
    pub const CLEAR_ERRORS: u8 = 0x07;
    pub const SET_EVENTS: u8 = 0x08;
    pub const WRITE_REGISTER: u8 = 0x0D;
    pub const WRITE_BUFFER: u8 = 0x0E;
    pub const GET_EVENTS: u8 = 0x12;
    pub const GET_RECEIVED: u8 = 0x13;
    pub const GET_SIGNAL: u8 = 0x14;
    pub const GET_ERRORS: u8 = 0x17;
    pub const READ_REGISTER: u8 = 0x1D;
    pub const READ_BUFFER: u8 = 0x1E;
    pub const STANDBY: u8 = 0x80;
    pub const RECEIVE: u8 = 0x82;
    pub const SEND: u8 = 0x83;
    pub const SLEEP: u8 = 0x84;
    pub const SET_FREQUENCY: u8 = 0x86;
    pub const CALIBRATE: u8 = 0x89;
    pub const SET_PACKET_TYPE: u8 = 0x8A;
    pub const SET_MODULATION: u8 = 0x8B;
    pub const SET_PACKET: u8 = 0x8C;
    pub const SET_LEVEL: u8 = 0x8E;
    pub const SET_BUFFER_START: u8 = 0x8F;
    pub const SET_MODE_AFTERWARDS: u8 = 0x93;
    pub const SET_AMPLIFIER: u8 = 0x95;
    pub const SET_REGULATOR: u8 = 0x96;
    pub const SET_CLOCK_POWER: u8 = 0x97;
    pub const CALIBRATE_IMAGE: u8 = 0x98;
    pub const SET_ANTENNA_SWITCH: u8 = 0x9D;
}

mod register {
    pub const SYNC_WORD: u16 = 0x0740;
    pub const SENSITIVITY: u16 = 0x0889;
    pub const CLAMP: u16 = 0x08D8;
}

/// What the chip raises DIO1 for, one bit each.
mod event {
    pub const SENT: u16 = 1 << 0;
    pub const RECEIVED: u16 = 1 << 1;
    pub const BAD_HEADER: u16 = 1 << 5;
    pub const BAD_CRC: u16 = 1 << 6;
    pub const TIMEOUT: u16 = 1 << 9;
    pub const ALL: u16 = SENT | RECEIVED | BAD_HEADER | BAD_CRC | TIMEOUT;
}

#[derive(Debug)]
pub enum Error {
    Esp(EspError),
    /// The chip stayed busy.
    Stuck,
    /// Something else than an SX1262 answers, or nothing does.
    NotFound,
    /// It started with these faults, one bit each.
    Faults(u16),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Esp(error) => error.fmt(f),
            Self::Stuck => write!(f, "the radio stopped answering"),
            Self::NotFound => write!(f, "found no SX1262"),
            Self::Faults(bits) => write!(f, "the radio reports faults: {bits:#05x}"),
        }
    }
}

impl From<EspError> for Error {
    fn from(error: EspError) -> Self {
        Self::Esp(error)
    }
}

type Result<T, E = Error> = std::result::Result<T, E>;

/// The radio of a Heltec WiFi LoRa 32 V4: what it's connected to.
pub struct HeltecV4 {
    pub spi: SPI2<'static>,
    pub clock: Gpio9<'static>,
    pub to_radio: Gpio10<'static>,
    pub from_radio: Gpio11<'static>,
    pub select: Gpio8<'static>,
    pub reset: Gpio12<'static>,
    pub busy: Gpio13<'static>,
    pub dio1: Gpio14<'static>,
    pub amplifier: AmplifierPins,
}

/// Both sides need the same frequency, bandwidth and spreading factor.
#[derive(Debug, Clone, Copy)]
pub struct Settings {
    pub frequency_khz: u32,
    pub bandwidth: Bandwidth,
    /// 7 to 12.
    pub spreading_factor: u8,
    /// At the antenna.
    pub power_dbm: i8,
}

/// How wide the signal is. Wider is faster, but reaches less far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bandwidth {
    Khz125,
    Khz250,
    Khz500,
}

impl Bandwidth {
    fn khz(self) -> u32 {
        match self {
            Self::Khz125 => 125,
            Self::Khz250 => 250,
            Self::Khz500 => 500,
        }
    }

    /// The chip's number for it.
    fn code(self) -> u8 {
        match self {
            Self::Khz125 => 4,
            Self::Khz250 => 5,
            Self::Khz500 => 6,
        }
    }
}

/// What became of a packet.
pub enum Outcome {
    Received(Packet),
    /// One arrived damaged.
    Damaged,
    /// Ours is out.
    Sent,
    /// Ours never got out.
    NotSent,
}

pub struct Packet {
    pub data: Vec<u8>,
    pub rssi_dbm: f64,
    pub snr_db: f64,
}

/// The chip's DIO1, which is high while it has an event for us. Apart from the `Radio`, so that a thread
/// can wait for it.
pub struct EventPin(PinDriver<'static, Input>);

impl EventPin {
    /// Waits for the next event. The one before it lasts until `outcome` has read it.
    pub fn wait(&mut self) -> Result<(), EspError> {
        block_on(async {
            self.0.wait_for_low().await?;
            self.0.wait_for_high().await
        })
    }
}

/// It does one thing at a time: `listen` or `send`. Neither waits. `outcome` says what came of it.
pub struct Radio {
    spi: SpiDeviceDriver<'static, SpiDriver<'static>>,
    reset: PinDriver<'static, Output>,
    /// High while the chip can't take a command.
    busy: PinDriver<'static, Input>,
    amplifier: Amplifier,
}

impl Radio {
    /// Takes the pins. The chip does nothing until `start`.
    pub fn new(board: HeltecV4) -> Result<(Self, EventPin)> {
        let spi = SpiDeviceDriver::new_single(
            board.spi,
            board.clock,
            board.to_radio,
            Some(board.from_radio),
            Some(board.select),
            &SpiDriverConfig::new(),
            &SpiConfig::new().baudrate(8.MHz().into()),
        )?;
        // Pulled down, so that it's low while the chip is off.
        let event_pin = EventPin(PinDriver::input(board.dio1, Pull::Down)?);
        let radio = Self {
            spi,
            reset: PinDriver::output(board.reset)?,
            busy: PinDriver::input(board.busy, Pull::Floating)?,
            amplifier: Amplifier::new(board.amplifier)?,
        };
        Ok((radio, event_pin))
    }

    pub fn amplifier(&self) -> Kind {
        self.amplifier.kind
    }

    /// Resets the chip and sets it up from nothing. Then it's ready to `listen` or `send`.
    pub fn start(&mut self, settings: &Settings) -> Result<()> {
        self.reset()?;
        self.amplifier.turn_on()?;

        self.write_register(register::SYNC_WORD, &SYNC_WORD)?;
        if self.read_register::<2>(register::SYNC_WORD)? != SYNC_WORD {
            return Err(Error::NotFound);
        }

        // The chip powers its own clock, with 1.8 V from its DIO3 pin.
        let [_, high, middle, low] = CLOCK_START.to_be_bytes();
        self.command(command::SET_CLOCK_POWER, &[2, high, middle, low])?;
        // It has tried to start without that, and reports it as a fault.
        self.command(command::CLEAR_ERRORS, &[0, 0])?;
        // Everything, now that it has a clock.
        self.command(command::CALIBRATE, &[0x7F])?;
        // The efficient one.
        self.command(command::SET_REGULATOR, &[1])?;
        // DIO2 tells the amplifier's switch whether it's sending.
        self.command(command::SET_ANTENNA_SWITCH, &[1])?;
        // LoRa, not FSK.
        self.command(command::SET_PACKET_TYPE, &[1])?;
        // Keep the clock running between packets.
        self.command(command::SET_MODE_AFTERWARDS, &[0x30])?;
        // Received packets and those to send both go at the start of its memory.
        self.command(command::SET_BUFFER_START, &[0, 0])?;
        // Which events it notes, and which of them raise DIO1, DIO2 and DIO3.
        let [high, low] = event::ALL.to_be_bytes();
        self.command(command::SET_EVENTS, &[high, low, high, low, 0, 0, 0, 0])?;
        // The datasheet's own values for up to 22 dBm.
        self.command(command::SET_AMPLIFIER, &[4, 7, 0, 1])?;
        // Datasheet 15.2: otherwise it holds back too much if the antenna isn't perfect.
        let [clamp] = self.read_register(register::CLAMP)?;
        self.write_register(register::CLAMP, &[clamp | 0x1E])?;

        self.configure(settings)?;
        let [high, low] = self.query(&[command::GET_ERRORS, 0])?;
        match u16::from_be_bytes([high, low]) {
            0 => Ok(()),
            faults => Err(Error::Faults(faults)),
        }
    }

    /// Stops whatever it's doing, at once. Until the next `start`, it uses next to no power.
    pub fn turn_off(&mut self) -> Result<()> {
        self.amplifier.turn_off()?;
        // Works whatever state it's in, even asleep.
        self.reset()?;
        // Without keeping its settings.
        self.command(command::SLEEP, &[0])
    }

    /// Stops whatever it's doing. Then it's ready to `listen` or `send` with these settings.
    pub fn configure(&mut self, settings: &Settings) -> Result<()> {
        let Settings { frequency_khz, bandwidth, spreading_factor, power_dbm } = *settings;
        self.standby()?;

        // The chip has values for each band. The board is for these two.
        let band = if frequency_khz < 902_000 { [0xD7, 0xDB] } else { [0xE1, 0xE9] };
        self.command(command::CALIBRATE_IMAGE, &band)?;
        let frequency = u64::from(frequency_khz) * 1000 * STEPS_PER_CLOCK / CLOCK_HZ;
        self.command(command::SET_FREQUENCY, &(frequency as u32).to_be_bytes())?;

        // A symbol that lasts 16 ms or more needs a slower, sturdier way of sending.
        let symbol_us = (1000 << spreading_factor) / bandwidth.khz();
        let sturdier = u8::from(symbol_us >= 16_000);
        // One extra bit for every four, to repair small errors.
        let coding_rate = 1;
        self.command(
            command::SET_MODULATION,
            &[spreading_factor, bandwidth.code(), coding_rate, sturdier],
        )?;
        // Datasheet 15.1: this bit has to be off for 500 kHz, and on for the others.
        let [sensitivity] = self.read_register(register::SENSITIVITY)?;
        let sensitivity = match bandwidth {
            Bandwidth::Khz500 => sensitivity & !0x04,
            Bandwidth::Khz125 | Bandwidth::Khz250 => sensitivity | 0x04,
        };
        self.write_register(register::SENSITIVITY, &[sensitivity])?;

        let level = self.amplifier.kind.radio_level(power_dbm);
        // Takes 200 µs to get to that level.
        self.command(command::SET_LEVEL, &[level.to_be_bytes()[0], 4])
    }

    /// Receives until it's told to do something else.
    pub fn listen(&mut self) -> Result<()> {
        self.standby()?;
        self.amplifier.receive()?;
        self.set_packet(MAX_PACKET as u8)?;
        self.clear_events(event::ALL)?;
        let [_, high, middle, low] = RECEIVE_FOREVER.to_be_bytes();
        self.command(command::RECEIVE, &[high, middle, low])
    }

    /// Starts sending, and returns. `data` can have up to `MAX_PACKET` bytes; more are left out.
    pub fn send(&mut self, data: &[u8]) -> Result<()> {
        let data = &data[..data.len().min(MAX_PACKET)];
        self.standby()?;
        self.set_packet(data.len() as u8)?;
        self.clear_events(event::ALL)?;
        self.wait_until_ready()?;
        self.spi.transaction(&mut [
            Operation::Write(&[command::WRITE_BUFFER, 0]),
            Operation::Write(data),
        ])?;
        self.amplifier.transmit()?;
        let [_, high, middle, low] = SEND_TIMEOUT.to_be_bytes();
        self.command(command::SEND, &[high, middle, low])
    }

    /// What happened since the last time, if anything did. After `Sent` or `NotSent` it's idle.
    pub fn outcome(&mut self) -> Result<Option<Outcome>> {
        let [high, low] = self.query(&[command::GET_EVENTS, 0])?;
        let events = u16::from_be_bytes([high, low]);
        // Only these, so one that comes now isn't lost.
        self.clear_events(events)?;

        if events & event::SENT != 0 {
            return Ok(Some(Outcome::Sent));
        }
        if events & event::TIMEOUT != 0 {
            return Ok(Some(Outcome::NotSent));
        }
        // A packet with a bad CRC also counts as received, so this comes first.
        if events & event::BAD_CRC != 0 {
            return Ok(Some(Outcome::Damaged));
        }
        if events & event::RECEIVED != 0 {
            return self.read_packet().map(|packet| Some(Outcome::Received(packet)));
        }
        // One with a bad header doesn't, so a good one can have arrived since. That was read above.
        if events & event::BAD_HEADER != 0 {
            return Ok(Some(Outcome::Damaged));
        }
        Ok(None)
    }

    fn read_packet(&mut self) -> Result<Packet> {
        let [length, start] = self.query(&[command::GET_RECEIVED, 0])?;
        let [rssi, snr] = self.query(&[command::GET_SIGNAL, 0])?;
        let mut data = vec![0; usize::from(length)];
        self.wait_until_ready()?;
        self.spi.transaction(&mut [
            Operation::Write(&[command::READ_BUFFER, start, 0]),
            Operation::Read(&mut data),
        ])?;
        Ok(Packet {
            data,
            rssi_dbm: -f64::from(rssi) / 2.0,
            snr_db: f64::from(i8::from_be_bytes([snr])) / 4.0,
        })
    }

    fn reset(&mut self) -> Result<()> {
        self.reset.set_low()?;
        thread::sleep(Duration::from_millis(1));
        self.reset.set_high()?;
        thread::sleep(Duration::from_millis(5));
        Ok(())
    }

    /// Idle, with its clock running.
    fn standby(&mut self) -> Result<()> {
        self.command(command::STANDBY, &[1])
    }

    /// `length` is of the packet to send, or the longest to receive.
    fn set_packet(&mut self, length: u8) -> Result<()> {
        let [high, low] = PREAMBLE.to_be_bytes();
        // Each packet says how long it is, and has a CRC. The signal isn't inverted.
        let (header, crc, inverted) = (0, 1, 0);
        self.command(command::SET_PACKET, &[high, low, header, length, crc, inverted])
    }

    fn clear_events(&mut self, events: u16) -> Result<()> {
        self.command(command::CLEAR_EVENTS, &events.to_be_bytes())
    }

    fn command(&mut self, command: u8, arguments: &[u8]) -> Result<()> {
        self.wait_until_ready()?;
        self.spi.transaction(&mut [Operation::Write(&[command]), Operation::Write(arguments)])?;
        Ok(())
    }

    /// Sends `request`, then reads the answer. The chip needs a byte of time in between, so each
    /// request ends with a 0.
    fn query<const N: usize>(&mut self, request: &[u8]) -> Result<[u8; N]> {
        let mut answer = [0; N];
        self.wait_until_ready()?;
        self.spi.transaction(&mut [Operation::Write(request), Operation::Read(&mut answer)])?;
        Ok(answer)
    }

    fn read_register<const N: usize>(&mut self, register: u16) -> Result<[u8; N]> {
        let [high, low] = register.to_be_bytes();
        self.query(&[command::READ_REGISTER, high, low, 0])
    }

    fn write_register(&mut self, register: u16, values: &[u8]) -> Result<()> {
        let [high, low] = register.to_be_bytes();
        self.wait_until_ready()?;
        self.spi.transaction(&mut [
            Operation::Write(&[command::WRITE_REGISTER, high, low]),
            Operation::Write(values),
        ])?;
        Ok(())
    }

    /// Usually a few microseconds, and a few milliseconds after a calibration.
    fn wait_until_ready(&self) -> Result<()> {
        // It takes up to 0.6 µs after a command to say that it's busy.
        Ets::delay_us(1);
        let start = Instant::now();
        while self.busy.is_high() {
            if start.elapsed() > READY_TIMEOUT {
                return Err(Error::Stuck);
            }
            thread::yield_now();
        }
        Ok(())
    }
}
