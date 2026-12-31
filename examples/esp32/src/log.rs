//! `--log`: shows a board's log.

use std::io::{self, Write};
use std::thread;
use std::time::Duration;

use keel_esp32::watch::{self, Watch};
use keel_secure::channel::random;

use crate::connect;
use crate::console::PROMPT;

/// Between attempts to reach the log of a board that's restarting.
const PAUSE: Duration = Duration::from_secs(1);

/// What the terminal is used for.
#[derive(Clone, Copy, PartialEq)]
pub enum Screen {
    Log,
    /// Someone is typing, so only the more important lines are shown.
    Console,
}

impl Screen {
    fn show(self, text: &str) {
        match self {
            Screen::Log => println!("{text}"),
            Screen::Console => {
                // Replaces the prompt, and puts it below.
                println!("\r\x1b[K{text}");
                self.prompt();
            }
        }
    }

    fn prompt(self) {
        print!("{PROMPT}> ");
        let _ = io::stdout().flush();
    }

    /// Whether to show a line of the log, `TIME SEVERITY MODULE: MESSAGE`.
    fn wants(self, line: &str) -> bool {
        self == Screen::Log || !matches!(line.split(' ').nth(1), Some("DIAG" | "LO"))
    }
}

/// Shows the log until Ctrl+C, also after the board restarts.
pub fn show_log(board: &str, key: &str, screen: Screen) -> Result<(), String> {
    // Which start of the board the last line was from, and its number.
    let mut last = None;
    let mut problem = String::new();
    loop {
        let random = random()?;
        let started = connect(board, watch::PORT, watch::SILENCE).and_then(|mut stream| {
            let watch = Watch::start(&mut stream, key, random)?;
            Ok((stream, watch))
        });
        match started {
            Ok((mut stream, mut watch)) => {
                screen.show(&format!("--- log of {board} ---"));
                problem.clear();
                while let Ok(line) = watch.next_line(&mut stream) {
                    let Some((number, text)) = line else { continue };
                    let seen = matches!(&last, Some((boot, n)) if *boot == watch.boot && *n >= number);
                    if !seen {
                        if screen.wants(&text) {
                            screen.show(&text);
                        }
                        last = Some((watch.boot.clone(), number));
                    }
                }
                screen.show("--- connection lost, trying again ---");
            }
            // Once, not each time.
            Err(error) if error != problem => {
                screen.show(&format!("--- {error}, trying again ---"));
                problem = error;
            }
            Err(_) => {}
        }
        thread::sleep(PAUSE);
    }
}
