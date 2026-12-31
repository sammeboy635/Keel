//! What's in `esp32/secrets.txt`.

use keel_core::prelude::*;

settings! {
    pub struct Secrets {
        wifi_name: String, 1.. => "The network to join",
        wifi_password: String => "Its password, or nothing for an open network",
        // Shorter ones could be guessed.
        update_key: String, 32.. => "Whoever has this can update the program, read its log and use its console",
    }
}
