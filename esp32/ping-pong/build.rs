//! Gives the program what's in `esp32/secrets.txt`, for `env!`.

use std::path::Path;

use keel_esp32::secrets::Secrets;

fn main() -> Result<(), String> {
    embuild::espidf::sysenv::output();
    println!("cargo:rerun-if-changed=../secrets.txt");
    let secrets = Secrets::read(Path::new("../secrets.txt"))
        .map_err(|error| format!("{error}. Fill in a copy of esp32/secrets.example.txt"))?;
    println!("cargo:rustc-env=WIFI_NAME={}", secrets.wifi_name);
    println!("cargo:rustc-env=WIFI_PASSWORD={}", secrets.wifi_password);
    println!("cargo:rustc-env=UPDATE_KEY={}", secrets.update_key);
    Ok(())
}
