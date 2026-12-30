//! Publishes position and attitude from a Septentrio GNSS receiver.

use septentrio_sbf::{
    PvtSolutionType, SbfAttEuler, SbfBody, SbfError, SbfFrame, SbfFrameReader, SbfPvtGeodetic,
};

use keel_core::prelude::*;
use keel_stream::{StreamBytes, StreamStatus};
use crate::messages::{GnssAttitude, GnssPosition};

telemetry! {
    pub struct SeptentrioTlm {
        fix: String, HI "Fix: {fix}" => "Kind of position the receiver has",
        satellites: u32 => "Satellites used",
        latitude_deg: f64 => "Latest latitude",
        longitude_deg: f64 => "Latest longitude",
        height_m: f64 => "Latest height above the ellipsoid",
        heading_deg: f64 => "Latest heading",
        blocks: u32 => "SBF blocks received",
        undecoded: u32 => "Blocks that couldn't be decoded, or of an unknown kind",
        receiving: bool, HI "Receiving: {receiving}" => "Blocks are arriving",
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
        /// The receiver sent something.
        Received(Msg<StreamBytes>) from Septentrio.port,
        /// The port opened or closed.
        Port(Msg<StreamStatus>) from Septentrio.port,
        /// Time to see whether any blocks came since the last time.
        CheckSilence every 5 s,
    }
}

/// Broadcasts `GnssPosition` and `GnssAttitude`, but only while the receiver has them, so nobody
/// mistakes a missing value for a real one.
///
/// The receiver must be set up to send the PVTGeodetic and AttEuler blocks to this port.
pub struct Septentrio {
    /// The port that the receiver is on, such as a `Serial`.
    pub port: NodeId,
}

impl Component for Septentrio {
    type Event = SeptentrioEvent;
    type Params = ();
    type Tlm = SeptentrioTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let mut reader = SbfFrameReader::new();
        let mut heard = false;
        let mut port_open = false;

        while let Some(event) = ctx.next().await {
            match event {
                SeptentrioEvent::Received(bytes) => {
                    // They can hold part of a block, or several.
                    reader.push(&bytes.data);
                    while let Some(block) = reader.next_frame() {
                        heard = true;
                        tlm!(ctx, receiving = true);
                        handle_block(block, &mut ctx);
                    }
                }
                SeptentrioEvent::Port(status) => port_open = status.open,
                SeptentrioEvent::CheckSilence => {
                    tlm!(ctx, receiving = heard);
                    heard = false;
                }
                SeptentrioEvent::Cmd(SeptentrioCmd::Send { .. }) if !port_open => {
                    log!(ctx, WARN, "Can't send: the port isn't open");
                }
                SeptentrioEvent::Cmd(SeptentrioCmd::Send { command }) => {
                    // The receiver runs a command when it gets a carriage return.
                    let data = format!("{command}\r").into_bytes();
                    send!(ctx, self.port, StreamBytes { data });
                }
            }
        }
    }
}

fn handle_block(block: Result<SbfFrame, SbfError>, ctx: &mut Context<Septentrio>) {
    match block.map(|frame| frame.body) {
        Ok(SbfBody::PvtGeodetic(pvt)) => publish_position(&pvt, ctx),
        Ok(SbfBody::AttEuler(att)) => publish_attitude(&att, ctx),
        Ok(_) => tlm!(ctx, blocks += 1),
        Err(_) => tlm!(ctx, blocks += 1, undecoded += 1),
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
        send!(ctx, ALL_NODES, position);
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
        send!(ctx, ALL_NODES, attitude);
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
