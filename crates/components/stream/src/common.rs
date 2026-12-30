//! What every kind of port needs.

use std::time::Duration;

/// How long a read waits for something to arrive, before it's checked whether to stop.
pub const QUIET: Duration = Duration::from_millis(100);
/// How long a port stays closed, at least. Until then, the old reader could still take what's meant for
/// the new one.
pub const CLOSED: Duration = QUIET.saturating_mul(2);

/// As text on one line, or in hex if it isn't text.
pub fn readable(data: &[u8]) -> String {
    let is_text = |c: char| !c.is_control() || matches!(c, '\r' | '\n' | '\t');
    match std::str::from_utf8(data) {
        Ok(text) if text.chars().all(is_text) => text.escape_debug().to_string(),
        _ => data.iter().map(|byte| format!("{byte:02x}")).collect::<Vec<_>>().join(" "),
    }
}
