//! Provisioning from the app (e.g. Improv Wi-Fi over a serial port): while the
//! wifimanager provisions (no saved network, or it could not connect), the app
//! can hand it a network as the AP panel or BLE would, and gets the result,
//! without a restart. Also the networks of the last provisioning scan.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;
use core::net::Ipv4Addr;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use portable_atomic::{AtomicBool, Ordering};
use serde::Serialize;

use crate::structs::SetupData;

/// A network seen by the last provisioning scan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanEntry {
    pub ssid: String,
    /// dBm
    pub rssi: i8,
    /// Needs a password.
    pub secured: bool,
}

/// Why [`provision`] did not connect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProvisionError {
    /// The wifimanager is not provisioning (a network is saved and in use).
    NotProvisioning,
    /// SSID or password do not fit.
    Invalid,
    /// It could not connect to that network.
    Failed,
}

static PROVISIONING: AtomicBool = AtomicBool::new(false);
static SETUP: Signal<CriticalSectionRawMutex, SetupData> = Signal::new();
/// `Some(address)` once connected (`None` inside: connected, no address yet),
/// `Err` when it failed.
static RESULT: Signal<CriticalSectionRawMutex, Result<Option<Ipv4Addr>, ProvisionError>> =
    Signal::new();
static SCAN: Mutex<CriticalSectionRawMutex, RefCell<Vec<ScanEntry>>> =
    Mutex::new(RefCell::new(Vec::new()));
/// The station is connected (the connection task scans on request then).
static CONNECTED: AtomicBool = AtomicBool::new(false);
static SCAN_REQUEST: Signal<CriticalSectionRawMutex, ()> = Signal::new();
static SCAN_DONE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Networks in reach: while provisioning the last provisioning scan, while
/// connected a fresh scan (a few seconds; the radio leaves the channel
/// briefly), otherwise none.
pub async fn scan() -> Vec<ScanEntry> {
    if provisioning() {
        return scan_results();
    }
    if !CONNECTED.load(Ordering::Relaxed) {
        return Vec::new();
    }
    // a client may ask every few seconds: each scan takes the station off its
    // channel, so a recent result is reused
    let last = LAST_SCAN.lock(|l| l.get());
    if last.is_some_and(|t| t.elapsed() < SCAN_REUSE) {
        return scan_results();
    }
    SCAN_DONE.reset();
    SCAN_REQUEST.signal(());
    match embassy_time::with_timeout(embassy_time::Duration::from_secs(15), SCAN_DONE.wait()).await
    {
        Ok(()) => {
            LAST_SCAN.lock(|l| l.set(Some(embassy_time::Instant::now())));
            scan_results()
        }
        Err(_) => Vec::new(),
    }
}

/// How long a scan while connected is reused.
const SCAN_REUSE: embassy_time::Duration = embassy_time::Duration::from_secs(10);
static LAST_SCAN: Mutex<CriticalSectionRawMutex, core::cell::Cell<Option<embassy_time::Instant>>> =
    Mutex::new(core::cell::Cell::new(None));

pub(crate) fn set_connected(connected: bool) {
    CONNECTED.store(connected, Ordering::Relaxed);
}

pub(crate) async fn scan_requested() {
    SCAN_REQUEST.wait().await
}

pub(crate) fn scan_done() {
    SCAN_DONE.signal(());
}

/// The scan list entries of a scan result.
pub(crate) fn entries(aps: &[esp_radio::wifi::ap::AccessPointInfo]) -> Vec<ScanEntry> {
    aps.iter()
        .map(|ap| ScanEntry {
            ssid: String::from(ap.ssid.as_str()),
            rssi: ap.signal_strength,
            secured: !matches!(
                ap.auth_method,
                None | Some(esp_radio::wifi::AuthenticationMethod::None)
            ),
        })
        .collect()
}

/// Whether the wifimanager is provisioning (waiting for a network).
pub fn provisioning() -> bool {
    PROVISIONING.load(Ordering::Relaxed)
}

/// The networks of the last scan (provisioning, or [`scan`]).
pub fn scan_results() -> Vec<ScanEntry> {
    SCAN.lock(|s| s.borrow().clone())
}

/// Tries `ssid` with `psk` (empty: an open network) like a setup from the AP
/// panel: on success the network is saved and stays in use, and the address
/// is returned (`None` if DHCP took longer than 10 s).
pub async fn provision(ssid: &str, psk: &str) -> Result<Option<Ipv4Addr>, ProvisionError> {
    #[derive(Serialize)]
    struct Json<'a> {
        ssid: &'a str,
        psk: &'a str,
    }
    if !provisioning() {
        return Err(ProvisionError::NotProvisioning);
    }
    let json = serde_json::to_vec(&Json { ssid, psk }).map_err(|_| ProvisionError::Invalid)?;
    let setup = SetupData::from_slice(&json).map_err(|_| ProvisionError::Invalid)?;
    RESULT.reset();
    SETUP.signal(setup);
    RESULT.wait().await
}

pub(crate) fn set_provisioning(on: bool) {
    PROVISIONING.store(on, Ordering::Relaxed);
    if !on {
        SCAN.lock(|s| s.borrow_mut().clear());
    }
}

pub(crate) fn take_setup() -> Option<SetupData> {
    SETUP.try_take()
}

pub(crate) fn report(result: Result<Option<Ipv4Addr>, ProvisionError>) {
    RESULT.signal(result);
}

pub(crate) fn set_scan(entries: Vec<ScanEntry>) {
    SCAN.lock(|s| *s.borrow_mut() = entries);
}
