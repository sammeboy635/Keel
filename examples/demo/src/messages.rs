//! Messages between components.

use keel_core::prelude::*;

messages! {
    // 1 and 2 are the ping-pong example's, which the tests run alongside these.
    /// Where the vehicle is. Only sent with a fix. Values the receiver doesn't have are NaN.
    ///
    /// `tow_ms` is the time of week, and `height_m` is above the ellipsoid. `fix` is one of:
    ///
    /// - 0: none
    /// - 1: standalone
    /// - 2: differential
    /// - 3: fixed location
    /// - 4: RTK fixed
    /// - 5: RTK float
    /// - 6: SBAS
    /// - 7: moving-base RTK fixed
    /// - 8: moving-base RTK float
    /// - 10: PPP
    3 GnssPosition {
        1 tow_ms: u32,
        2 week: u32,
        3 fix: u32,
        4 satellites: u32,
        5 latitude_deg: f64,
        6 longitude_deg: f64,
        7 height_m: f64,
        8 vel_north_mps: f64,
        9 vel_east_mps: f64,
        10 vel_up_mps: f64,
        11 h_accuracy_m: f64,
        12 v_accuracy_m: f64,
    }
    /// Where the vehicle points. Only sent with a heading. Values the receiver doesn't have are NaN.
    ///
    /// `tow_ms` is the time of week. `roll_deg` is NaN with only two antennas, which can't
    /// measure it. `quality` is how well the receiver knows the baselines between its antennas:
    ///
    /// - 0: unknown
    /// - 1: float
    /// - 2: fixed, the most accurate
    4 GnssAttitude {
        1 tow_ms: u32,
        2 week: u32,
        3 heading_deg: f64,
        4 pitch_deg: f64,
        5 roll_deg: f64,
        6 quality: u32,
    }
    /// One measurement, in the IMU's own axes: m/s2, which includes gravity, and rad/s.
    /// `device_time_us` is the IMU's clock. It starts over when the IMU restarts.
    /// `temperature_c` is inside the IMU, and `reliable` is whether the IMU vouches for both
    /// the acceleration and the rotation rate.
    5 ImuSample {
        1 device_time_us: u64,
        2 accel_x: f64,
        3 accel_y: f64,
        4 accel_z: f64,
        5 gyro_x: f64,
        6 gyro_y: f64,
        7 gyro_z: f64,
        8 temperature_c: f64,
        9 reliable: bool,
    }
}
