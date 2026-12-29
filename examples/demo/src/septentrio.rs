//! Publishes position and attitude from a Septentrio GNSS receiver.

use std::fs::File;
use std::io;

use septentrio_sbf::{
    PvtSolutionType, SbfAttEuler, SbfBody, SbfError, SbfFrame, SbfFrameReader, SbfPvtGeodetic,
};

use keel_core::prelude::*;
use crate::messages::{GnssAttitude, GnssPosition};
use crate::serial::{self, SerialLink};

params! {
    pub struct SeptentrioParams {
        port: String = String::new() => "Serial port, such as /dev/ttyUSB0 (empty = not connected)",
        baud: u32 = 115_200, 4_800..=4_000_000 => "Speed of the serial port, the same as the receiver's",
    }
}

tlm! {
    pub struct SeptentrioTlm {
        fix: String, HI "Fix: {fix}" => "Kind of position the receiver has",
        satellites: u32 => "Satellites used",
        latitude_deg: f64 => "Latest latitude",
        longitude_deg: f64 => "Latest longitude",
        height_m: f64 => "Latest height above the ellipsoid",
        heading_deg: f64 => "Latest heading",
        blocks: u32 => "SBF blocks received",
        undecoded: u32 => "Blocks that couldn't be decoded, or of an unknown kind",
        receiver: String, HI "Receiver: {receiver}" => "What the connection to the receiver is doing",
    }
}

commands! {
    pub enum SeptentrioCmd {
        1 Send { command: String } => "Send the receiver one of its own commands, without spaces",
    }
}

events! {
    pub enum SeptentrioEvent {
        Cmd(SeptentrioCmd),
        ParamChanged(&'static str),
        /// The receiver sent a block.
        Block(Result<SbfFrame, SbfError>),
        /// Reading failed, so no more blocks will come.
        Stopped,
        /// Time to open the port, or to check that blocks are arriving.
        Check,
    }
}

/// Broadcasts `GnssPosition` and `GnssAttitude`, but only while the receiver has them, so nobody
/// mistakes a missing value for a real one.
///
/// The receiver must be set up to send the PVTGeodetic and AttEuler blocks to this port.
pub struct Septentrio;

impl Component for Septentrio {
    type Event = SeptentrioEvent;
    type Params = SeptentrioParams;
    type Tlm = SeptentrioTlm;

    fn run(self, rx: Inbox<Self>, mut ctx: Context<Self>) {
        let check = ctx.timer(|| SeptentrioEvent::Check);
        check.every(serial::CHECK_EVERY);
        let mut link = SerialLink::new();

        for event in rx {
            match event {
                SeptentrioEvent::Block(block) => {
                    if link.received(ctx.now_us()) {
                        handle_block(block, &mut ctx);
                    }
                }
                SeptentrioEvent::Check => {
                    let SeptentrioParams { port, baud } = ctx.params();
                    link.check(&port, baud, ctx.now_us(), |input| {
                        ctx.source(read_blocks(input), SeptentrioEvent::Stopped)
                    });
                }
                SeptentrioEvent::ParamChanged(SeptentrioParams::baud) => {
                    if let Err(error) = link.set_baud(ctx.params().baud, ctx.now_us()) {
                        ctx.log.write(Severity::WARN, format!("Can't change the baud rate: {error}"));
                    }
                }
                SeptentrioEvent::ParamChanged(SeptentrioParams::port) | SeptentrioEvent::Stopped => {
                    link.close();
                }
                SeptentrioEvent::ParamChanged(_) => {}
                SeptentrioEvent::Cmd(SeptentrioCmd::Send { command }) => {
                    // The receiver runs a command when it gets a carriage return.
                    if let Err(error) = link.write(format!("{command}\r").as_bytes()) {
                        ctx.log.write(Severity::WARN, format!("Can't send: {error}"));
                    }
                }
            }
            let status = link.status().to_string();
            if ctx.tlm.receiver != status {
                ctx.tlm.update(|t| t.receiver = status);
            }
        }
    }
}

/// Waits for the next block each time it's called. One read can hold part of a block or several.
fn read_blocks(mut port: File) -> impl FnMut() -> io::Result<SeptentrioEvent> {
    let mut reader = SbfFrameReader::new();
    move || loop {
        if let Some(block) = reader.next_frame() {
            return Ok(SeptentrioEvent::Block(block));
        }
        reader.push(&serial::read(&mut port)?);
    }
}

fn handle_block(block: Result<SbfFrame, SbfError>, ctx: &mut Context<Septentrio>) {
    match block.map(|frame| frame.body) {
        Ok(SbfBody::PvtGeodetic(pvt)) => publish_position(&pvt, ctx),
        Ok(SbfBody::AttEuler(att)) => publish_attitude(&att, ctx),
        Ok(_) => ctx.tlm.update(|t| t.blocks += 1),
        Err(_) => ctx.tlm.update(|t| {
            t.blocks += 1;
            t.undecoded += 1;
        }),
    }
}

fn publish_position(pvt: &SbfPvtGeodetic, ctx: &mut Context<Septentrio>) {
    let position = position(pvt);
    // Not the receiver's own type if the position isn't sent, for example because of an error.
    let solution = position.as_ref().map_or(PvtSolutionType::NoPvt, |_| solution_type(pvt));
    ctx.tlm.update(|t| {
        t.blocks += 1;
        t.fix = format!("{solution:?}");
        t.satellites = position.as_ref().map_or(0, |p| p.satellites);
        if let Some(p) = &position {
            t.latitude_deg = p.latitude_deg;
            t.longitude_deg = p.longitude_deg;
            t.height_m = p.height_m;
        }
    });
    if let Some(position) = position {
        ctx.bus.send(ALL_NODES, &position);
    }
}

fn publish_attitude(att: &SbfAttEuler, ctx: &mut Context<Septentrio>) {
    let attitude = attitude(att);
    ctx.tlm.update(|t| {
        t.blocks += 1;
        if let Some(a) = &attitude {
            t.heading_deg = a.heading_deg;
        }
    });
    if let Some(attitude) = attitude {
        ctx.bus.send(ALL_NODES, &attitude);
    }
}

/// Bits 0-3 of the mode.
fn solution_type(pvt: &SbfPvtGeodetic) -> PvtSolutionType {
    let number = pvt.mode & 0x0F;
    PvtSolutionType::try_from([number].as_slice()).unwrap_or(PvtSolutionType::Other(number))
}

/// `None` without a fix.
fn position(pvt: &SbfPvtGeodetic) -> Option<GnssPosition> {
    let fix = u32::from(pvt.mode & 0x0F);
    let place = [pvt.latitude, pvt.longitude, pvt.height];
    if fix == 0 || pvt.error != 0 || place.into_iter().any(|v| known(v).is_nan()) {
        return None;
    }
    Some(GnssPosition {
        tow_ms: pvt.tow,
        week: pvt.wnc.into(),
        fix,
        satellites: pvt.nr_sv.into(),
        latitude_deg: pvt.latitude.to_degrees(),
        longitude_deg: pvt.longitude.to_degrees(),
        height_m: pvt.height,
        vel_north_mps: known(pvt.vn),
        vel_east_mps: known(pvt.ve),
        vel_up_mps: known(pvt.vu),
        h_accuracy_m: accuracy(pvt.h_accuracy),
        v_accuracy_m: accuracy(pvt.v_accuracy),
    })
}

/// `None` if the receiver has no heading.
fn attitude(att: &SbfAttEuler) -> Option<GnssAttitude> {
    let heading_deg = known(att.heading);
    if att.mode == 0 || heading_deg.is_nan() {
        return None;
    }
    // Whether roll is measured, and `GnssAttitude::quality`. With two antennas (modes 1 and 2)
    // there is no roll, but the receiver sends 0 for it.
    let (has_roll, quality) = match att.mode {
        1 => (false, 1),
        2 => (false, 2),
        3 => (true, 1),
        4 => (true, 2),
        _ => (false, 0),
    };
    Some(GnssAttitude {
        tow_ms: att.tow,
        week: att.wnc.into(),
        heading_deg,
        pitch_deg: known(att.pitch),
        roll_deg: if has_roll { known(att.roll) } else { f64::NAN },
        quality,
    })
}

/// The receiver sends -2e10 for a value it doesn't have. Here that becomes NaN.
fn known(value: impl Into<f64>) -> f64 {
    let value = value.into();
    if value.is_finite() && value > -1.9e10 { value } else { f64::NAN }
}

/// From centimeters, where 65535 means unknown.
fn accuracy(cm: u16) -> f64 {
    if cm == u16::MAX { f64::NAN } else { f64::from(cm) / 100.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MISSING: f32 = -2e10;

    fn pvt() -> SbfPvtGeodetic {
        SbfPvtGeodetic {
            mode: 4,
            latitude: std::f64::consts::FRAC_PI_4,
            longitude: -std::f64::consts::FRAC_PI_2,
            height: 12.5,
            h_accuracy: 150,
            v_accuracy: u16::MAX,
            vu: MISSING,
            ..Default::default()
        }
    }

    #[test]
    fn position_uses_degrees_and_meters_and_marks_missing_values() {
        let position = position(&pvt()).unwrap();
        assert_eq!(position.fix, 4);
        assert!((position.latitude_deg - 45.0).abs() < 1e-9);
        assert!((position.longitude_deg + 90.0).abs() < 1e-9);
        assert_eq!(position.h_accuracy_m, 1.5);
        assert!(position.v_accuracy_m.is_nan());
        assert!(position.vel_up_mps.is_nan());
    }

    #[test]
    fn solution_type_ignores_the_other_mode_bits() {
        let solution = |mode| solution_type(&SbfPvtGeodetic { mode, ..pvt() });
        assert_eq!(solution(4), PvtSolutionType::RtkFixed);
        assert_eq!(solution(0x80 | 1), PvtSolutionType::StandAlone);
        assert_eq!(solution(9), PvtSolutionType::Other(9));
    }

    #[test]
    fn no_position_without_a_fix() {
        assert!(position(&SbfPvtGeodetic { mode: 0, ..pvt() }).is_none());
        assert!(position(&SbfPvtGeodetic { error: 1, ..pvt() }).is_none());
        assert!(position(&SbfPvtGeodetic { latitude: MISSING.into(), ..pvt() }).is_none());
    }

    #[test]
    fn no_attitude_without_a_heading() {
        let att = SbfAttEuler { mode: 2, heading: 90.0, ..Default::default() };
        assert_eq!(attitude(&att).unwrap().heading_deg, 90.0);
        assert!(attitude(&SbfAttEuler { mode: 0, ..att.clone() }).is_none());
        assert!(attitude(&SbfAttEuler { heading: MISSING, ..att }).is_none());
    }

    #[test]
    fn attitude_mode_decides_roll_and_quality() {
        // Mode, whether roll is measured, quality. The receiver sends a roll of 0 for each.
        for (mode, has_roll, quality) in
            [(1, false, 1), (2, false, 2), (3, true, 1), (4, true, 2), (5, false, 0)]
        {
            let att = SbfAttEuler { mode, ..Default::default() };
            let attitude = attitude(&att).unwrap();
            assert_eq!(!attitude.roll_deg.is_nan(), has_roll, "mode {mode}");
            assert_eq!(attitude.quality, quality, "mode {mode}");
        }
    }

    #[test]
    fn known_rejects_missing_and_infinite_values() {
        assert_eq!(known(-1.5), -1.5);
        assert!(known(MISSING).is_nan());
        assert!(known(f64::INFINITY).is_nan());
    }
}
