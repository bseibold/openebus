//! The web interface password: storage in NVS and checking.
//! Hashing and header parsing: `openebus_device::auth`.

use alloc::string::String;
use core::cell::RefCell;

use critical_section::Mutex;
use embassy_time::Timer;
use esp_hal_wifimanager::Key;
use log::{info, warn};
use openebus_device::auth::{self, PasswordError};

use crate::config;

/// NVS key of the password hash.
const KEY: Key = Key::from_str("oe_web_pass");

/// The stored hash, `None` without a password.
static HASH: Mutex<RefCell<Option<String>>> = Mutex::new(RefCell::new(None));

/// Delay after a wrong password, against guessing.
const FAILURE_DELAY_MS: u64 = 1000;

/// Loads the hash from NVS; call once at boot, after [`config::load`].
pub async fn load() {
    let Some(nvs) = config::nvs() else {
        return;
    };
    if let Ok(hash) = nvs.get::<String>(&KEY).await {
        critical_section::with(|cs| HASH.borrow_ref_mut(cs).replace(hash));
    }
    info!(
        "web password {}",
        if password_set() { "set" } else { "not set" }
    );
}

/// Whether a password is set.
pub fn password_set() -> bool {
    critical_section::with(|cs| HASH.borrow_ref(cs).is_some())
}

/// Whether `password` is right; always true without a password. No delay.
pub fn verify(password: Option<&str>) -> bool {
    let hash = critical_section::with(|cs| HASH.borrow_ref(cs).clone());
    match (hash, password) {
        (None, _) => true,
        (Some(hash), Some(password)) => auth::verify(&hash, password),
        (Some(_), None) => false,
    }
}

/// [`verify`] for an `Authorization` header (HTTP Basic). No delay.
pub fn verify_header(authorization: Option<&str>) -> bool {
    verify(authorization.and_then(auth::basic_password).as_deref())
}

/// [`verify`], waiting a second after a wrong password.
pub async fn check(password: Option<&str>) -> bool {
    let ok = verify(password);
    if !ok {
        warn!("wrong password");
        Timer::after_millis(FAILURE_DELAY_MS).await;
    }
    ok
}

/// [`check`] for an `Authorization` header.
pub async fn check_header(authorization: Option<&str>) -> bool {
    check(authorization.and_then(auth::basic_password).as_deref()).await
}

/// Why a password could not be changed.
#[derive(Debug)]
pub enum SetError {
    Invalid(PasswordError),
    /// NVS unavailable or write failed.
    Storage,
}

impl core::fmt::Display for SetError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Invalid(e) => write!(f, "{e}"),
            Self::Storage => write!(f, "could not be saved"),
        }
    }
}

/// Sets a new password, or removes it (`None`).
pub async fn set(password: Option<&str>) -> Result<(), SetError> {
    let nvs = config::nvs().ok_or(SetError::Storage)?;
    match password {
        Some(password) => {
            auth::validate(password).map_err(SetError::Invalid)?;
            let rng = esp_hal::rng::Rng::new();
            let mut salt = [0u8; 16];
            for chunk in salt.chunks_mut(4) {
                chunk.copy_from_slice(&rng.random().to_le_bytes());
            }
            let hash = auth::hash(password, &salt);
            nvs.set(&KEY, hash.as_str()).await.map_err(|e| {
                warn!("could not save the password: {e:?}");
                SetError::Storage
            })?;
            critical_section::with(|cs| HASH.borrow_ref_mut(cs).replace(hash));
            info!("web password set");
        }
        None => {
            // deleting a missing key is fine
            let _ = nvs.delete(&KEY).await;
            critical_section::with(|cs| HASH.borrow_ref_mut(cs).take());
            info!("web password removed");
        }
    }
    Ok(())
}
