//! What's in `esp32/secrets.txt`: the network to join, and the key that allows updates.

/// Shorter ones could be guessed.
const SHORTEST_KEY: usize = 32;

pub struct Secrets<'a> {
    pub wifi_name: &'a str,
    pub wifi_password: &'a str,
    /// Whoever has this can update the program, read its log and use its console.
    pub update_key: &'a str,
}

impl<'a> Secrets<'a> {
    /// Reads lines like `WIFI_NAME=home`. Says what's wrong if something is missing.
    pub fn read(text: &'a str) -> Result<Self, String> {
        let get = |name: &str| {
            let mut lines = text.lines().filter_map(|line| line.split_once('='));
            let value = lines.find(|(key, _)| key.trim() == name).map(|(_, value)| value.trim());
            value.ok_or(format!("secrets.txt has no {name}"))
        };
        let secrets = Self {
            wifi_name: get("WIFI_NAME")?,
            wifi_password: get("WIFI_PASSWORD")?,
            update_key: get("UPDATE_KEY")?,
        };
        if secrets.wifi_name.is_empty() {
            return Err("WIFI_NAME in secrets.txt is empty".to_string());
        }
        if secrets.update_key.len() < SHORTEST_KEY {
            return Err(format!("UPDATE_KEY in secrets.txt is shorter than {SHORTEST_KEY}"));
        }
        Ok(secrets)
    }
}
