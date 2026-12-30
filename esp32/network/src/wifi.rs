use esp_idf_svc::eventloop::EspSystemEventLoop;
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::nvs::EspDefaultNvsPartition;
use esp_idf_svc::sys::EspError;
use esp_idf_svc::wifi::{AuthMethod, ClientConfiguration, Configuration, EspWifi};
use keel_core::prelude::*;

messages! {
    100 WifiUp { 1 address: String }
}

telemetry! {
    pub struct WifiTlm {
        up: bool, HI "Connected: {up}" => "On the network, with an address",
        address: String => "Its address there, or the last one it had",
    }
}

events! {
    pub enum WifiEvent {
        Check every 500 ms,
        /// Long enough for the last attempt to have failed.
        Retry every 10 s,
    }
}

/// Joins a network and stays on it. Tells everyone each time it's back, with a `WifiUp`.
pub struct Wifi {
    pub modem: Modem<'static>,
    /// Where the radio's calibration is kept.
    pub settings: EspDefaultNvsPartition,
    pub name: &'static str,
    /// Empty for an open network.
    pub password: &'static str,
}

fn start(
    modem: Modem<'static>,
    settings: EspDefaultNvsPartition,
    name: &str,
    password: &str,
) -> Result<EspWifi<'static>, EspError> {
    let events = EspSystemEventLoop::take()?;
    let mut wifi = EspWifi::new(modem, events, Some(settings))?;
    let auth_method = if password.is_empty() { AuthMethod::None } else { AuthMethod::WPA2Personal };
    // Names over 32 bytes and passwords over 64 don't exist, so they're left out and won't connect.
    let ssid = name.try_into().unwrap_or_default();
    let password = password.try_into().unwrap_or_default();
    let config = ClientConfiguration { ssid, password, auth_method, ..Default::default() };
    wifi.set_configuration(&Configuration::Client(config))?;
    wifi.start()?;
    wifi.connect()?;
    Ok(wifi)
}

impl Component for Wifi {
    type Event = WifiEvent;
    type Params = ();
    type Tlm = WifiTlm;

    async fn run(self, mut ctx: Context<Self>) {
        let mut wifi = match start(self.modem, self.settings, self.name, self.password) {
            Ok(wifi) => wifi,
            Err(error) => return log!(ctx, WARN, "Can't start: {error}"),
        };
        log!(ctx, HI, "Joining {}", self.name);
        while let Some(event) = ctx.next().await {
            let up = wifi.is_up().unwrap_or(false);
            match event {
                WifiEvent::Check if up && !ctx.tlm.up => {
                    tlm!(ctx, up = true);
                    if let Ok(info) = wifi.sta_netif().get_ip_info() {
                        let address = info.ip.to_string();
                        log!(ctx, HI, "Address: {address}");
                        tlm!(ctx, address = address.clone());
                        send!(ctx, ALL_NODES, WifiUp { address });
                    }
                }
                WifiEvent::Check => tlm!(ctx, up = up),
                WifiEvent::Retry if !up => {
                    if let Err(error) = wifi.connect() {
                        log!(ctx, WARN, "Can't join {}: {error}", self.name);
                    }
                }
                WifiEvent::Retry => {}
            }
        }
    }
}
