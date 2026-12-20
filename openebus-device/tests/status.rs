//! The status: what the board reports (firmware, network, memory), what the
//! device adds (settings, updates, keys, uptime), and what is new per boot.

use openebus_api::{Byte, ConfigUpdate};
use openebus_device::server::Platform;
use openebus_device::testkit::{
    BOARD, BUILD_TIME, Request, Signer, TestDevice, VERSION, signed_firmware,
};
use openebus_device::updates::SettingsUpdate;

#[test]
fn the_status_has_the_firmware_of_the_board() {
    let td = TestDevice::new();
    td.platform().with_status(|info| {
        assert_eq!(info.version, VERSION);
        assert_eq!(info.board_id, BOARD);
        assert_eq!(info.board, "Kit board");
        assert_eq!(info.channel, "dev");
        assert_eq!(info.build_time, BUILD_TIME);
        assert!(info.image_size.is_some());
        assert!(info.slot_size.is_some());
    });
    assert_eq!(td.platform().ssid().as_deref(), Some("kit-net"));
}

#[test]
fn the_status_follows_the_settings() {
    let td = TestDevice::new();
    let update = ConfigUpdate {
        address: Some(Byte(0x30)),
        retries: Some(5),
        ..ConfigUpdate::default()
    };
    td.call(|p| p.set_config(&update)).unwrap();
    td.platform().with_status(|info| {
        assert_eq!(info.config.address, Byte(0x30));
        assert_eq!(info.config.retries, 5);
    });
}

#[test]
fn the_status_follows_the_update_settings_and_checks() {
    let td = TestDevice::new();
    let update = SettingsUpdate {
        auto: Some(true),
        channel: Some("beta".into()),
        ..SettingsUpdate::default()
    };
    td.call(|p| p.set_updates(&update)).unwrap();
    td.net().serve(
        "/updates/kit/beta/manifest.json",
        &openebus_device::testkit::manifest(
            &signed_firmware("3.0.0", "beta", BUILD_TIME + 1000, Signer::Trusted),
            "beta",
        ),
    );
    td.call(|p| p.check_updates()).unwrap();
    td.platform().with_status(|info| {
        assert!(info.updates.auto);
        assert_eq!(info.updates.channel, "beta");
        assert_eq!(info.updates.available.as_ref().unwrap().version, "3.0.0");
    });
}

#[test]
fn the_status_lists_the_keys_the_firmware_trusts() {
    let td = TestDevice::new();
    td.platform().with_status(|info| {
        assert_eq!(info.trusted_names[0], "maker");
        assert_eq!(info.trusted_keys[0], Signer::Trusted.key_id());
    });
}

#[test]
fn the_uptime_is_the_fake_clock() {
    let td = TestDevice::new();
    let start = td.platform().with_status(|info| info.uptime_secs);
    td.advance_ms(75_000);
    let now = td.platform().with_status(|info| info.uptime_secs);
    assert_eq!(now - start, 75);
}

#[test]
fn every_boot_has_its_own_boot_id() {
    // a client that sees the id change knows the adapter restarted
    let mut td = TestDevice::new();
    let first = td.platform().with_status(|info| info.boot_id);
    assert_eq!(
        td.platform().with_status(|info| info.boot_id),
        first,
        "stable within a boot"
    );
    td.reboot();
    let second = td.platform().with_status(|info| info.boot_id);
    assert_ne!(first, second);
    td.reboot();
    let third = td.platform().with_status(|info| info.boot_id);
    assert!(third != first && third != second);
}

#[test]
fn the_status_text_for_curl_lists_the_firmware() {
    let td = TestDevice::new();
    let reply = td.request(&Request::get("/status"));
    assert_eq!(reply.status, 200);
    assert!(reply.text().contains(VERSION), "{}", reply.text());
}

#[test]
fn the_status_json_needs_no_password_but_says_whether_the_caller_may_change_things() {
    let td = TestDevice::new();
    let by = td.call(|p| p.caller(None, None));
    td.call(|p| {
        p.set_password(
            openebus_device::server::PasswordOp::Plain("correct horse".into()),
            &by,
        )
    })
    .unwrap();
    let anonymous = td.request(&Request::get("/api/status")).json();
    assert_eq!(anonymous["authorized"], false);
    assert_eq!(anonymous["password_set"], true);
    let owner = td
        .request(&Request::get("/api/status").basic("correct horse"))
        .json();
    assert_eq!(owner["authorized"], true);
    assert_eq!(owner["firmware"]["version"], VERSION);
}
