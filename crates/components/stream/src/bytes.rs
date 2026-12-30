use keel_core::prelude::*;

messages! {
    /// Bytes from a device, or for one, whatever kind of port it's on. They can hold part of a
    /// packet, or several. Ports ignore those sent to `ALL_NODES`.
    120 StreamBytes { 1 data: Vec<u8> }
    /// A port opened or closed. `open` doesn't mean that the device is there: a USB adapter's port also
    /// opens without one.
    121 StreamStatus { 1 open: bool }
}
