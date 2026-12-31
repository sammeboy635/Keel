//! `esp32/secrets.txt`: the network to join, and the key that allows updates.

use std::fs;
use std::path::Path;

/// Shorter ones could be guessed.
const SHORTEST_KEY: usize = 32;

#[derive(Clone)]
pub struct Secrets {
    pub wifi_name: String,
    pub wifi_password: String,
    pub update_key: String,
}

impl Secrets {
    /// Reads lines like `WIFI_NAME=home`. Says what's wrong if something is missing.
    pub fn read(path: &Path) -> Result<Self, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("can't read secrets.txt: {e}"))?;
        let get = |name: &str| {
            let mut lines = text.lines().filter_map(|line| line.split_once('='));
            let value = lines.find(|(key, _)| key.trim() == name).map(|(_, value)| value.trim());
            value.map(str::to_string).ok_or(format!("secrets.txt has no {name}"))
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

/// For the `build.rs` of a program in `esp32`: gives it what's in `esp32/secrets.txt`, for `env!`.
pub fn give_to_program() -> Result<(), String> {
    const FILE: &str = "../secrets.txt";
    println!("cargo:rerun-if-changed={FILE}");
    let secrets = Secrets::read(Path::new(FILE))
        .map_err(|error| format!("{error}. Fill in a copy of esp32/secrets.example.txt"))?;
    println!("cargo:rustc-env=WIFI_NAME={}", secrets.wifi_name);
    println!("cargo:rustc-env=WIFI_PASSWORD={}", secrets.wifi_password);
    println!("cargo:rustc-env=UPDATE_KEY={}", secrets.update_key);
    Ok(())
}
