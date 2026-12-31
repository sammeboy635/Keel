//! The terminal's screen, which `Console` and `Terminal` share: one prints the log, and the other has a
//! prompt at the bottom. This keeps the log above the prompt.
//!
//! They don't send each other messages for this, or `Console` would hear its own output.

use std::io::{self, IsTerminal, Write};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The prompt, while someone can type after it.
static PROMPT: Mutex<Option<&str>> = Mutex::new(None);

pub fn print(text: &str) {
    let prompt = lock();
    if let Some(prompt) = *prompt {
        // Clears the line with the prompt, and puts the prompt below.
        print!("\r\x1b[K{text}\n{prompt}> ");
        let _ = io::stdout().flush();
    } else {
        println!("{text}");
    }
}

pub fn show_prompt(text: &'static str) {
    let mut prompt = lock();
    print!("{text}> ");
    let _ = io::stdout().flush();
    // A file, or another program, only gets the lines one after another.
    if io::stdout().is_terminal() {
        *prompt = Some(text);
    }
}

/// For when someone has typed a line, so what's printed next goes below it.
pub fn hide_prompt() {
    *lock() = None;
}

fn lock() -> MutexGuard<'static, Option<&'static str>> {
    PROMPT.lock().unwrap_or_else(PoisonError::into_inner)
}
