//! The screen: an SSD1306 with 128 x 64 pixels, over I2C.

use std::fmt;
use std::thread;
use std::time::Duration;

use embedded_graphics::mono_font::ascii::FONT_6X10;
use embedded_graphics::mono_font::{MonoTextStyle, MonoTextStyleBuilder};
use embedded_graphics::pixelcolor::BinaryColor;
use embedded_graphics::prelude::*;
use embedded_graphics::text::{Baseline, Text};
use esp_idf_svc::hal::gpio::{Gpio17, Gpio18, Gpio21, Gpio36, Output, PinDriver};
use esp_idf_svc::hal::i2c::{I2cConfig, I2cDriver, I2C0};
use esp_idf_svc::hal::units::FromValueType;
use esp_idf_svc::sys::EspError;
use ssd1306::mode::BufferedGraphicsMode;
use ssd1306::prelude::*;
use ssd1306::{I2CDisplayInterface, Ssd1306};

/// How many lines of text fit on the screen, and how many characters on each.
pub const LINES: usize = 6;
pub const COLUMNS: usize = 21;

/// Each character is 6 pixels wide and 10 high, so 4 rows of pixels are left over.
const LINE_HEIGHT: usize = 10;
const TOP: usize = 2;

/// Black behind the letters, so that new text replaces what was there.
const STYLE: MonoTextStyle<BinaryColor> = MonoTextStyleBuilder::new()
    .font(&FONT_6X10)
    .text_color(BinaryColor::On)
    .background_color(BinaryColor::Off)
    .build();

/// How long the screen gets after its power is turned on, and after its reset.
const POWER_UP: Duration = Duration::from_millis(50);
const RESET: Duration = Duration::from_millis(10);

/// What the screen is connected to.
pub struct ScreenPins {
    pub i2c: I2C0<'static>,
    pub data: Gpio17<'static>,
    pub clock: Gpio18<'static>,
    pub reset: Gpio21<'static>,
    /// Low turns the power on.
    pub power: Gpio36<'static>,
}

#[derive(Debug)]
pub enum Error {
    Esp(EspError),
    /// The screen didn't confirm what was sent to it.
    NoAnswer,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Esp(error) => error.fmt(f),
            Self::NoAnswer => write!(f, "the screen doesn't answer"),
        }
    }
}

impl From<EspError> for Error {
    fn from(error: EspError) -> Self {
        Self::Esp(error)
    }
}

type Result<T> = std::result::Result<T, Error>;

type Driver = Ssd1306<
    I2CInterface<I2cDriver<'static>>,
    DisplaySize128x64,
    BufferedGraphicsMode<DisplaySize128x64>,
>;

pub struct Screen {
    /// Keeps a copy of every pixel, and only sends the part that was drawn on.
    /// In a box, because that copy is 1 KB, and `run` would hold space for it several times.
    driver: Box<Driver>,
    reset: PinDriver<'static, Output>,
    power: PinDriver<'static, Output>,
}

impl Screen {
    pub fn new(pins: ScreenPins) -> Result<Self> {
        let config = I2cConfig::new().baudrate(400.kHz().into());
        let i2c = I2cDriver::new(pins.i2c, pins.data, pins.clock, &config)?;
        let interface = I2CDisplayInterface::new(i2c);
        let driver = Ssd1306::new(interface, DisplaySize128x64, DisplayRotation::Rotate0)
            .into_buffered_graphics_mode();
        Ok(Self {
            driver: Box::new(driver),
            reset: PinDriver::output(pins.reset)?,
            power: PinDriver::output(pins.power)?,
        })
    }

    /// Turns the screen on, with nothing on it. Also gets it going again after an error.
    pub fn start(&mut self) -> Result<()> {
        self.reset.set_low()?;
        self.power.set_low()?;
        thread::sleep(POWER_UP);
        self.reset.set_high()?;
        thread::sleep(RESET);
        self.driver.init().map_err(|_| Error::NoAnswer)?;
        self.show()
    }

    /// Only its pixels. The power stays on, because the board can have other things on it.
    pub fn turn_off(&mut self) -> Result<()> {
        self.driver.set_display_on(false).map_err(|_| Error::NoAnswer)
    }

    /// Replaces a line, counted from 0, once `show` is called. What doesn't fit is left out.
    pub fn draw(&mut self, line: usize, text: &str) {
        let text = format!("{text:<COLUMNS$.COLUMNS$}");
        let corner = Point::new(0, (TOP + line * LINE_HEIGHT) as i32);
        // It only draws on the copy, which can't fail.
        let _ = Text::with_baseline(&text, corner, STYLE, Baseline::Top).draw(&mut *self.driver);
    }

    /// Sends what was drawn. All of the screen takes about 25 ms, and one line about 6.
    pub fn show(&mut self) -> Result<()> {
        self.driver.flush().map_err(|_| Error::NoAnswer)
    }
}
