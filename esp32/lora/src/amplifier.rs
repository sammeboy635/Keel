//! The amplifier between the radio and the antenna. There are two kinds of V4, with different ones.

use std::fmt;
use std::thread;
use std::time::Duration;

use esp_idf_svc::hal::gpio::{Gpio2, Gpio46, Gpio5, Gpio7, Output, PinDriver, Pull};
use esp_idf_svc::sys::EspError;

/// How long its power and pins take to settle.
const SETTLE: Duration = Duration::from_millis(1);

/// The levels that the SX1262 itself can send at, in dBm. It goes up to 22, but both amplifiers
/// already give all they can at 21.
const RADIO_LEVELS: std::ops::RangeInclusive<i8> = -9..=21;

/// The pins it's connected to.
pub struct AmplifierPins {
    pub power: Gpio7<'static>,
    /// Turns it on. Also tells the two kinds apart, because only the KCT8103L holds it high.
    pub enable: Gpio2<'static>,
    pub gc1109_transmit: Gpio46<'static>,
    pub kct8103l_transmit: Gpio5<'static>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// On a V4.2.
    Gc1109,
    /// On a V4.3.
    Kct8103l,
}

impl Kind {
    /// How many dB it adds to what the radio sends at `level` dBm. It adds less to a strong signal.
    ///
    /// From the firmware of the Meshtastic project. A real board can differ by a few dB.
    fn gain(self, level: i8) -> i8 {
        match (self, level) {
            (Self::Gc1109, ..=15) => 11,
            (Self::Gc1109, 16..=17) => 10,
            (Self::Gc1109, 18..=19) => 9,
            (Self::Kct8103l, ..=13) => 13,
            (Self::Kct8103l, 14..=15) => 12,
            (Self::Kct8103l, 16..=17) => 11,
            (Self::Kct8103l, 18) => 10,
            (Self::Kct8103l, 19) => 9,
            (_, 20) => 8,
            (_, _) => 7,
        }
    }

    /// The level that the radio has to send at for `power_dbm` to reach the antenna.
    pub fn radio_level(self, power_dbm: i8) -> i8 {
        RADIO_LEVELS
            .into_iter()
            .find(|&level| level + self.gain(level) >= power_dbm)
            .unwrap_or(*RADIO_LEVELS.end())
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Gc1109 => "GC1109",
            Self::Kct8103l => "KCT8103L",
        })
    }
}

/// It starts off.
pub struct Amplifier {
    pub kind: Kind,
    /// High to amplify what's sent, low to amplify what's received.
    transmit: PinDriver<'static, Output>,
    enable: PinDriver<'static, Output>,
    /// Stays on, because without `enable` it uses next to nothing.
    _power: PinDriver<'static, Output>,
}

impl Amplifier {
    pub fn new(pins: AmplifierPins) -> Result<Self, EspError> {
        let mut power = PinDriver::output(pins.power)?;
        power.set_high()?;
        thread::sleep(SETTLE);

        let enable = PinDriver::input(pins.enable, Pull::Floating)?;
        thread::sleep(SETTLE);
        let kind = if enable.is_high() { Kind::Kct8103l } else { Kind::Gc1109 };

        let mut transmit = match kind {
            Kind::Gc1109 => PinDriver::output(pins.gc1109_transmit)?,
            Kind::Kct8103l => PinDriver::output(pins.kct8103l_transmit)?,
        };
        transmit.set_low()?;
        let mut enable = enable.try_into_output()?;
        enable.set_low()?;
        Ok(Self { kind, transmit, enable, _power: power })
    }

    pub fn turn_on(&mut self) -> Result<(), EspError> {
        self.transmit.set_low()?;
        self.enable.set_high()
    }

    pub fn turn_off(&mut self) -> Result<(), EspError> {
        self.transmit.set_low()?;
        self.enable.set_low()
    }

    pub fn transmit(&mut self) -> Result<(), EspError> {
        self.transmit.set_high()
    }

    pub fn receive(&mut self) -> Result<(), EspError> {
        self.transmit.set_low()
    }
}
