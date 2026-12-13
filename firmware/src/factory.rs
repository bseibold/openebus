//! Factory reset: deletes every setting in NVS and restarts.
//!
//! Kept: the rollback records (`oe_rb_*`: they keep automatic updates from
//! installing a firmware that was already rolled back; see `rollback`), and
//! with `keep_wifi` the saved WiFi network. The firmware itself is not
//! touched. Deleting all keys of the namespace (instead of a list) also
//! catches settings added later.

use esp_hal_wifimanager::WIFI_NVS_KEY;
use log::{info, warn};

use crate::config;

/// Deletes the settings; the caller restarts afterwards. Returns the number
/// of deleted keys.
pub async fn reset(keep_wifi: bool) -> Result<usize, &'static str> {
    let nvs = config::nvs().ok_or("settings storage unavailable")?;
    let keys = nvs.keys().await.map_err(|e| {
        warn!("factory reset: cannot list the settings: {e:?}");
        "cannot read the settings"
    })?;
    let mut deleted = 0;
    for key in keys {
        let keep = key.as_str().starts_with("oe_rb_") || (keep_wifi && key == WIFI_NVS_KEY);
        if keep {
            continue;
        }
        if let Err(e) = nvs.delete(&key).await {
            warn!("factory reset: cannot delete {}: {e:?}", key.as_str());
            return Err("cannot delete the settings");
        }
        deleted += 1;
    }
    // the definitions are marked obsolete and erased at the restart
    crate::defs::forget_all();
    warn!(
        "factory reset: {deleted} settings deleted{}",
        if keep_wifi { ", WiFi network kept" } else { "" }
    );
    info!("restarting with the default settings");
    Ok(deleted)
}
