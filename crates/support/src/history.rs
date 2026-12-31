//! The latest log lines and bus messages, for the console and the web page.

use std::collections::VecDeque;

use keel_core::prelude::*;

/// Keeps the latest lines and messages, in the order they arrived.
///
/// Each kind has half of that to itself, so a component that sends hundreds of messages a second
/// doesn't push out the log lines.
pub struct History {
    limit: usize,
    /// Each with its number, counting from 0.
    items: VecDeque<(u64, Msg)>,
    messages: usize,
    added: u64,
}

impl History {
    /// Keeps `limit` of them. With 0, it only counts them.
    pub fn new(limit: usize) -> Self {
        Self { limit, items: VecDeque::new(), messages: 0, added: 0 }
    }

    pub fn add(&mut self, item: Msg) {
        if self.limit == 0 {
            self.added += 1;
            return;
        }
        if self.items.len() == self.limit {
            // Makes room by dropping its own kind, unless the other has more than its half.
            let drop_message = if is_message(&item) {
                self.messages >= self.limit / 2
            } else {
                self.messages > self.limit / 2
            };
            let oldest = self.items.iter().position(|(_, i)| is_message(i) == drop_message);
            self.items.remove(oldest.unwrap_or(0));
            self.messages -= usize::from(drop_message);
        }
        self.messages += usize::from(is_message(&item));
        self.items.push_back((self.added, item));
        self.added += 1;
    }

    /// How many it can keep.
    pub fn limit(&self) -> usize {
        self.limit
    }

    /// How many were ever added.
    pub fn added(&self) -> u64 {
        self.added
    }

    /// What's still kept, from number `first` on.
    pub fn since(&self, first: u64) -> impl Iterator<Item = &Msg> {
        let start = self.items.partition_point(|(number, _)| *number < first);
        self.items.iter().skip(start).map(|(_, item)| item)
    }
}

fn is_message(item: &Msg) -> bool {
    !item.is_log()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use keel_core::messages::Packed;
    use keel_core::params::ParamAsk;
    use keel_core::schema::Schema;

    use super::*;

    const LIMIT: usize = 100;

    fn item(schema: Schema) -> Msg {
        let contents = Packed { schema, payload: Vec::new() };
        Msg { at: Duration::ZERO, source: "a".into(), src: 1, dst: ALL_NODES, contents }
    }

    #[test]
    fn many_messages_do_not_push_out_lines() {
        let mut history = History::new(LIMIT);
        (0..LIMIT / 2).for_each(|_| history.add(item(LogPacket::SCHEMA)));
        (0..LIMIT * 3).for_each(|_| history.add(item(ParamAsk::SCHEMA)));
        assert_eq!(history.since(0).count(), LIMIT);
        assert_eq!(history.since(0).filter(|i| !is_message(i)).count(), LIMIT / 2);
        // Lines use the room that messages leave, and the other way around.
        (0..LIMIT * 3).for_each(|_| history.add(item(LogPacket::SCHEMA)));
        assert_eq!(history.since(0).filter(|i| is_message(i)).count(), LIMIT / 2);
        assert_eq!(history.since(history.added() - 1).count(), 1);
    }
}
