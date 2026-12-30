//! Keeps params in the chip's flash, across restarts and updates:
//! `Saver { store: Flash { partition } }`.

mod flash;

pub use flash::Flash;
