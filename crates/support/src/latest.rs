//! The latest telemetry, for components that don't keep a `Handle` to every instance.

use std::slice;

use keel_core::prelude::*;

/// Keeps the last telemetry from each instance.
#[derive(Default)]
pub struct LatestTlm {
    items: Vec<Msg>,
}

impl LatestTlm {
    /// Replaces what that instance sent before. One in another program can have the same name, but its
    /// telemetry comes from a link.
    pub fn add(&mut self, item: Msg) {
        let is_same = |old: &&mut Msg| old.src == item.src && old.source == item.source;
        match self.items.iter_mut().find(is_same) {
            Some(old) => *old = item,
            None => self.items.push(item),
        }
    }

    pub fn iter(&self) -> slice::Iter<'_, Msg> {
        self.items.iter()
    }

    /// From this instance.
    pub fn of(&self, instance: &str) -> Option<&Msg> {
        self.iter().find(|item| item.source == instance)
    }
}
