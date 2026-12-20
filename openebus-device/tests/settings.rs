//! The eBUS settings (address, sending, lockout, retries) as the HTTP
//! server's `Platform` sees them: defaults, what is kept over a reboot,
//! what is refused, and when sending is saved as enabled.

use openebus_api::{Byte, ConfigUpdate, ErrorCode};
use openebus_device::server::Platform;
use openebus_device::testkit::TestDevice;

fn config(td: &TestDevice) -> openebus_api::Config {
    td.platform().with_status(|info| info.config)
}

/// `POST /api/config` with the fields `f` sets.
fn change(
    td: &TestDevice,
    f: impl FnOnce(&mut ConfigUpdate),
) -> Result<openebus_api::Config, ErrorCode> {
    let mut update = ConfigUpdate::default();
    f(&mut update);
    td.call(|p| p.set_config(&update))
}

#[test]
fn a_new_adapter_only_listens_with_the_lowest_priority_address() {
    let td = TestDevice::new();
    let c = config(&td);
    assert_eq!(c.address, Byte(0xFF));
    assert!(!c.tx_enabled, "sending must be switched on deliberately");
    assert_eq!((c.lockout, c.retries), (3, 3));
}

#[test]
fn a_change_is_answered_with_the_new_settings_and_kept_over_a_reboot() {
    let mut td = TestDevice::new();
    let new = change(&td, |u| {
        u.address = Some(Byte(0x30));
        u.lockout = Some(10);
        u.retries = Some(1);
    })
    .unwrap();
    assert_eq!((new.address, new.lockout, new.retries), (Byte(0x30), 10, 1));
    assert_eq!(config(&td), new);

    td.reboot();
    assert_eq!(
        config(&td),
        new,
        "settings are stored, not only held in RAM"
    );
}

#[test]
fn fields_that_are_not_in_the_update_stay_as_they_were() {
    let td = TestDevice::new();
    change(&td, |u| u.retries = Some(7)).unwrap();
    change(&td, |u| u.lockout = Some(9)).unwrap();
    let c = config(&td);
    assert_eq!((c.retries, c.lockout), (7, 9));
}

#[test]
fn an_address_that_is_not_a_master_is_refused_and_nothing_changes() {
    let mut td = TestDevice::new();
    // 0x08 is a slave address (the heat pump's), a bus master needs a master address
    let refused = change(&td, |u| {
        u.address = Some(Byte(0x08));
        u.retries = Some(9);
    });
    assert_eq!(refused, Err(ErrorCode::Invalid));
    assert_eq!(config(&td).retries, 3, "a refused update changes nothing");
    td.reboot();
    assert_eq!(config(&td).retries, 3);
}

#[test]
fn a_lockout_beyond_the_standard_is_refused() {
    let td = TestDevice::new();
    let refused = change(&td, |u| u.lockout = Some(26));
    assert_eq!(refused, Err(ErrorCode::Invalid));
    let accepted = change(&td, |u| u.lockout = Some(25));
    assert!(accepted.is_ok());
}

#[test]
fn sending_is_saved_as_enabled_only_after_the_bus_driver_confirmed_it() {
    let mut td = TestDevice::new();
    let c = change(&td, |u| u.tx_enabled = Some(true)).unwrap();
    assert!(c.tx_enabled, "switched on at once ...");

    // ... but a restart before the driver saw a working bus switches it off
    // again: a TX pin that holds the bus down must not lock the adapter out
    td.reboot();
    assert!(!config(&td).tx_enabled);

    change(&td, |u| u.tx_enabled = Some(true)).unwrap();
    td.confirm_tx();
    td.reboot();
    assert!(config(&td).tx_enabled, "confirmed: kept");
}

#[test]
fn switching_sending_off_is_saved_at_once_and_needs_a_new_confirmation_to_come_back() {
    let mut td = TestDevice::new();
    change(&td, |u| u.tx_enabled = Some(true)).unwrap();
    td.confirm_tx();
    change(&td, |u| u.tx_enabled = Some(false)).unwrap();
    td.reboot();
    assert!(!config(&td).tx_enabled);

    change(&td, |u| u.tx_enabled = Some(true)).unwrap();
    td.reboot();
    assert!(
        !config(&td).tx_enabled,
        "the old confirmation does not count"
    );
}
