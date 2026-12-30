//! Where the values are kept.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::PathBuf;

/// Keeps one text across restarts. A `PathBuf` keeps it in that file.
pub trait Store: Send + 'static {
    /// The text that was last saved; empty if there's none yet.
    fn load(&self) -> io::Result<String>;

    /// Replaces it. A power loss must leave either the old text or the new.
    fn save(&self, text: &str) -> io::Result<()>;
}

impl Store for PathBuf {
    fn load(&self) -> io::Result<String> {
        match fs::read_to_string(self) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
            result => result.map_err(|error| with_path(self, error)),
        }
    }

    /// Writes a new file and then swaps it in.
    fn save(&self, text: &str) -> io::Result<()> {
        let new = self.with_extension("new");
        let write = || {
            let mut file = File::create(&new)?;
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            fs::rename(&new, self)
        };
        write().map_err(|error| with_path(self, error))
    }
}

fn with_path(path: &PathBuf, error: io::Error) -> io::Error {
    io::Error::new(error.kind(), format!("{}: {error}", path.display()))
}
