//! The latest telemetry, for components that show or record it.

use keel_core::prelude::*;

/// Keeps the last telemetry from each instance.
#[derive(Default)]
pub struct LatestTlm {
    /// Each with its number, counting from 0.
    items: Vec<(u64, Msg)>,
    added: u64,
}

impl LatestTlm {
    /// Replaces what that instance sent before. One in another program can have the same name, but its
    /// telemetry comes from a link.
    pub fn add(&mut self, item: Msg) {
        let new = (self.added, item);
        let is_same = |old: &Msg| old.src == new.1.src && old.source == new.1.source;
        match self.items.iter_mut().find(|(_, old)| is_same(old)) {
            Some(old) => *old = new,
            None => self.items.push(new),
        }
        self.added += 1;
    }

    /// How many were ever added.
    pub fn added(&self) -> u64 {
        self.added
    }

    /// Those that were added from number `first` on. With 0, that's all of them.
    pub fn since(&self, first: u64) -> impl Iterator<Item = &Msg> {
        self.items.iter().filter(move |(number, _)| *number >= first).map(|(_, item)| item)
    }

    /// From this instance.
    pub fn of(&self, instance: &str) -> Option<&Msg> {
        self.since(0).find(|item| item.source == instance)
    }
}
