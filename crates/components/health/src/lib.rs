//! Warns when another component of a keel program hangs or stops.

mod health;

pub use health::{Health, HealthCmd, HealthEvent, HealthTlm};
