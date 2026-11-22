//! Changing the saved WiFi network (web interface, console).
//!
//! esp-hal-wifimanager stores the network as JSON `{"ssid": .., "psk": ..}`
//! under [`WIFI_NVS_KEY`] and uses it at the next boot; without it, it opens
//! the setup access point.

use alloc::string::String;
use core::cell::RefCell;

use critical_section::Mutex;
use embassy_time::Timer;
use esp_hal_wifimanager::WIFI_NVS_KEY;
use log::{info, warn};

use crate::config;

/// The saved network's SSID, read at boot by [`load`].
static SSID: Mutex<RefCell<Option<String>>> = Mutex::new(RefCell::new(None));

/// Reads the saved network's SSID; call once at boot, after `config::load`.
pub async fn load() {
    let ssid = saved_ssid().await;
    critical_section::with(|cs| *SSID.borrow_ref_mut(cs) = ssid);
}

/// The saved network's SSID (as of boot).
pub fn ssid() -> Option<String> {
    critical_section::with(|cs| SSID.borrow_ref(cs).clone())
}

async fn saved_ssid() -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Setup {
        ssid: String,
    }
    let stored = config::nvs()?.get::<String>(&WIFI_NVS_KEY).await.ok()?;
    serde_json::from_str::<Setup>(&stored).ok().map(|s| s.ssid)
}

/// Saves a network for the next boot (an empty `password` is an open network).
pub async fn save(ssid: &str, password: &str) -> Result<(), &'static str> {
    #[derive(serde::Serialize)]
    struct Setup<'a> {
        ssid: &'a str,
        psk: &'a str,
    }
    openebus_device::console::validate_wifi(ssid, password)?;
    let nvs = config::nvs().ok_or("settings storage unavailable")?;
    let json = serde_json::to_string(&Setup {
        ssid,
        psk: password,
    })
    .map_err(|_| "invalid network")?;
    nvs.set(&WIFI_NVS_KEY, json.as_str()).await.map_err(|e| {
        warn!("could not save the WiFi network: {e:?}");
        "could not be saved"
    })?;
    info!("WiFi network {ssid:?} saved");
    Ok(())
}

/// Forgets the saved network: the next boot opens the setup access point.
pub async fn forget() -> Result<(), &'static str> {
    let nvs = config::nvs().ok_or("settings storage unavailable")?;
    let _ = nvs.delete(&WIFI_NVS_KEY).await;
    info!("WiFi network forgotten");
    Ok(())
}

/// Restarts after `ms` (time to answer the request).
pub async fn restart_after(ms: u64) -> ! {
    info!("restarting");
    Timer::after_millis(ms).await;
    esp_hal::system::software_reset()
}
