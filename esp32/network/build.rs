//! Puts `esp32/secrets.txt` in the program, if it's there and filled in.

use std::path::Path;

use keel_esp32::secrets::Secrets;

fn main() {
    embuild::espidf::sysenv::output();
    println!("cargo:rerun-if-changed=../secrets.txt");
    match Secrets::read(Path::new("../secrets.txt")) {
        Ok(secrets) => {
            println!("cargo:rustc-env=WIFI_NAME={}", secrets.wifi_name);
            println!("cargo:rustc-env=WIFI_PASSWORD={}", secrets.wifi_password);
            println!("cargo:rustc-env=UPDATE_KEY={}", secrets.update_key);
        }
        Err(error) => println!("cargo:warning=Updates over the network are off: {error}"),
    }
}
