//! Updates from a server (the test's `MemNet` plays it): the check, the
//! install into the slot and the restart, what is refused, the scheduled
//! loop, and the device definitions the adapter fetches by itself.

use openebus_api::auth::hex;
use openebus_device::server::{Platform, RequestError};
use openebus_device::testkit::{
    BUILD_TIME, FIRMWARE_PATH, MANIFEST_PATH, Request, Signer, TestDevice, VERSION, definition,
    device, firmware, manifest, signed_definition, signed_firmware,
};
use openebus_device::updates::{LastResult, SettingsUpdate, UpdatesStatus};
use serde_json::json;

/// A day later than the running firmware.
const NEW_BUILD: u64 = BUILD_TIME + 86_400;

fn newer(signer: Signer) -> Vec<u8> {
    signed_firmware("2.0.0", "dev", NEW_BUILD, signer)
}

fn check(td: &TestDevice) -> UpdatesStatus {
    td.call(|p| p.check_updates()).expect("the check runs")
}

fn version(td: &TestDevice) -> String {
    td.platform().with_status(|info| info.version.to_string())
}

/// The status of the last update, after what the background task did.
fn updates(td: &TestDevice) -> UpdatesStatus {
    td.platform().updates()
}

fn auto(td: &TestDevice, on: bool) {
    let update = SettingsUpdate {
        auto: Some(on),
        ..SettingsUpdate::default()
    };
    td.call(|p| p.set_updates(&update)).unwrap();
}

// ---------------------------------------------------------------------------
// Check

#[test]
fn a_new_adapter_knows_its_server_and_channel_and_has_checked_nothing() {
    let td = TestDevice::new();
    let u = updates(&td);
    assert_eq!(u.channel, "dev");
    assert_eq!(u.default_server, "http://updates.test/updates");
    assert_eq!(u.last_result, None);
    assert!(u.available.is_none());
}

#[test]
fn a_check_finds_a_newer_image_and_says_which() {
    let td = TestDevice::new();
    td.offer_firmware(&newer(Signer::Trusted));
    let u = check(&td);
    assert_eq!(u.last_result, Some(LastResult::Available));
    let available = u.available.unwrap();
    assert_eq!(available.version, "2.0.0");
    assert_eq!(available.build_time, NEW_BUILD);
    assert_eq!(
        td.net().paths(),
        [MANIFEST_PATH],
        "only the manifest is fetched"
    );
    assert_eq!(version(&td), VERSION, "nothing installed by a check");
}

#[test]
fn a_manifest_that_is_not_newer_means_up_to_date() {
    let td = TestDevice::new();
    td.offer_firmware(&signed_firmware(
        "0.9.0",
        "dev",
        BUILD_TIME,
        Signer::Trusted,
    ));
    let u = check(&td);
    assert_eq!(u.last_result, Some(LastResult::UpToDate));
    assert!(u.available.is_none());
}

#[test]
fn a_server_that_does_not_answer_is_an_error_not_a_crash() {
    let td = TestDevice::new();
    // nothing is served: 404
    let u = check(&td);
    assert_eq!(u.last_result, Some(LastResult::Error));
    assert!(u.last_error.is_some());
    assert!(u.busy.is_none());
}

#[test]
fn a_manifest_for_another_channel_is_refused() {
    let td = TestDevice::new();
    let release = signed_firmware("2.0.0", "release", NEW_BUILD, Signer::Trusted);
    td.net()
        .serve(MANIFEST_PATH, &manifest(&release, "release"));
    let u = check(&td);
    assert_eq!(u.last_result, Some(LastResult::Error));
    assert_eq!(
        u.last_error.as_deref(),
        Some("server offers an image for another channel")
    );
    assert!(u.available.is_none());
}

#[test]
fn the_settings_are_validated_and_kept_over_a_reboot() {
    let mut td = TestDevice::new();
    let bad = SettingsUpdate {
        channel: Some("not a channel!".into()),
        ..SettingsUpdate::default()
    };
    assert!(td.call(|p| p.set_updates(&bad)).is_err());

    let good = SettingsUpdate {
        auto: Some(true),
        channel: Some("beta".into()),
        interval_h: Some(6),
        server: Some("http://other.test/up".into()),
    };
    td.call(|p| p.set_updates(&good)).unwrap();
    td.reboot();
    let u = updates(&td);
    assert!(u.auto);
    assert_eq!(u.channel, "beta");
    assert_eq!(u.interval_h, 6);
    assert_eq!(u.server, "http://other.test/up");
}

// ---------------------------------------------------------------------------
// Install

#[test]
fn an_install_writes_the_slot_asks_for_a_restart_and_the_next_boot_runs_the_new_image() {
    let mut td = TestDevice::new();
    let image = newer(Signer::Trusted);
    td.offer_firmware(&image);

    td.platform().install_update().unwrap();
    td.run_for(60_000);

    assert_eq!(td.restarts(), 1, "the new firmware is started by a restart");
    assert_eq!(td.slot().activated().as_deref(), Some(&image[..]));
    assert_eq!(td.net().paths(), [MANIFEST_PATH, FIRMWARE_PATH]);

    td.reboot();
    assert_eq!(version(&td), "2.0.0");
    assert!(td.slot().activated().is_none(), "the slot is used up");
    // the new boot has nothing newer to offer
    assert_eq!(check(&td).last_result, Some(LastResult::UpToDate));
}

#[test]
fn an_image_signed_by_a_key_nobody_trusts_is_not_installed() {
    let td = TestDevice::new();
    td.offer_firmware(&newer(Signer::Other));
    td.platform().install_update().unwrap();
    td.run_for(60_000);

    let u = updates(&td);
    assert_eq!(u.last_result, Some(LastResult::Error));
    assert!(u.last_error.unwrap().contains("trusted"));
    assert_eq!(td.restarts(), 0);
    assert!(td.slot().activated().is_none());
}

#[test]
fn an_unsigned_image_is_not_installed() {
    let td = TestDevice::new();
    let mut unsigned = firmware("2.0.0", "dev", NEW_BUILD);
    // a signed image fills whole sectors; this one has an empty signature sector
    unsigned.resize(unsigned.len().next_multiple_of(4096) + 4096, 0xff);
    td.offer_firmware(&unsigned);
    td.platform().install_update().unwrap();
    td.run_for(60_000);
    let u = updates(&td);
    assert_eq!(u.last_result, Some(LastResult::Error));
    assert!(u.last_error.unwrap().contains("not signed"));
    assert_eq!(td.restarts(), 0);
}

#[test]
fn an_owner_key_makes_that_signers_images_trusted() {
    let td = TestDevice::new();
    td.offer_firmware(&newer(Signer::Other));
    let body = json!({"add": {"id": hex(&Signer::Other.key_id()), "name": "me"}});
    td.press_button_in(1_000);
    let reply = td.request(&Request::post("/api/owner-keys", &body.to_string()));
    assert_eq!(reply.status, 200);

    td.platform().install_update().unwrap();
    td.run_for(60_000);
    assert_eq!(td.restarts(), 1);
}

#[test]
fn an_image_that_says_another_channel_than_its_manifest_is_not_installed() {
    let td = TestDevice::new();
    let release = signed_firmware("2.0.0", "release", NEW_BUILD, Signer::Trusted);
    // the manifest of the dev channel announces it, the image is a release
    td.net().serve(MANIFEST_PATH, &manifest(&release, "dev"));
    td.net().serve(FIRMWARE_PATH, &release);
    td.platform().install_update().unwrap();
    td.run_for(60_000);
    let u = updates(&td);
    assert_eq!(u.last_result, Some(LastResult::Error));
    assert_eq!(td.restarts(), 0);
}

#[test]
fn no_update_is_installed_while_a_new_firmware_is_on_trial() {
    // the previous firmware is the rollback target and must not be overwritten
    let td = TestDevice::new();
    td.offer_firmware(&newer(Signer::Trusted));
    td.set_trial(Some(30));
    assert_eq!(td.platform().install_update(), Err(RequestError::Trial(30)));
    td.run_for(60_000);
    assert_eq!(td.restarts(), 0);
    assert!(td.net().paths().is_empty(), "the server was not even asked");
}

#[test]
fn no_update_is_installed_while_the_partition_table_is_migrated() {
    let td = TestDevice::new();
    td.offer_firmware(&newer(Signer::Trusted));
    td.set_migrating(true);
    td.platform().install_update().unwrap();
    td.run_for(60_000);
    assert_eq!(td.restarts(), 0);
    assert!(td.slot().activated().is_none());
}

#[test]
fn a_second_request_while_one_runs_is_refused() {
    let td = TestDevice::new();
    td.offer_firmware(&newer(Signer::Trusted));
    td.platform().install_update().unwrap();
    assert_eq!(td.platform().install_update(), Err(RequestError::Busy));
}

// ---------------------------------------------------------------------------
// The schedule

#[test]
fn the_scheduled_check_runs_a_few_minutes_after_the_boot() {
    let td = TestDevice::new();
    auto(&td, true);
    // already up to date: the check does not install
    td.offer_firmware(&signed_firmware(
        "0.9.0",
        "dev",
        BUILD_TIME,
        Signer::Trusted,
    ));

    td.run_for(290_000);
    assert!(
        td.net().paths().is_empty(),
        "not yet: the first check waits"
    );
    td.run_for(60_000);
    assert_eq!(td.net().paths(), [MANIFEST_PATH]);
    assert_eq!(updates(&td).last_result, Some(LastResult::UpToDate));
}

#[test]
fn the_scheduled_check_installs_a_newer_image_when_auto_is_on() {
    let td = TestDevice::new();
    auto(&td, true);
    td.offer_firmware(&newer(Signer::Trusted));
    td.run_for(400_000);
    assert_eq!(td.restarts(), 1);
    assert!(td.slot().activated().is_some());
}

#[test]
fn without_auto_the_schedule_checks_nothing() {
    let td = TestDevice::new();
    td.offer_firmware(&newer(Signer::Trusted));
    td.run_for(3 * 3600 * 1000);
    assert!(td.net().paths().is_empty());
    assert_eq!(td.restarts(), 0);
}

#[test]
fn the_scheduled_check_comes_again_after_the_interval() {
    let td = TestDevice::new();
    auto(&td, true);
    td.offer_firmware(&signed_firmware(
        "0.9.0",
        "dev",
        BUILD_TIME,
        Signer::Trusted,
    ));
    td.run_for(400_000);
    assert_eq!(td.net().paths().len(), 1);
    // every 24 hours by default, plus up to a tenth
    td.run_for(24 * 3600 * 1000 + 3 * 3600 * 1000);
    assert_eq!(td.net().paths().len(), 2);
}

// ---------------------------------------------------------------------------
// Device definitions from the server

#[test]
fn the_catalog_of_device_types_is_fetched_on_request() {
    let td = TestDevice::new();
    assert!(td.platform().catalog_stale());
    td.offer_catalog(&[("wolf/cha", "Wolf CHA")]);
    td.call(|p| p.fetch_catalog()).unwrap();
    assert!(!td.platform().catalog_stale());
    let library: serde_json::Value = serde_json::from_str(&td.platform().library_json()).unwrap();
    assert_eq!(library["catalog"], true);
    assert_eq!(library["types"][0]["name"], "wolf/cha");
    assert_eq!(library["types"][0]["installed"], false);
}

#[test]
fn a_definition_a_new_device_needs_is_downloaded_and_installed_by_itself() {
    let td = TestDevice::new();
    td.offer_definition("wolf/cha", &signed_definition("wolf/cha", Signer::Trusted));
    let devices = [device("heatpump", 0x08, Some("wolf/cha"))];
    td.call(|p| p.set_devices(&devices)).unwrap();
    td.run_for(10_000);

    assert!(
        td.net()
            .paths()
            .iter()
            .any(|p| p.ends_with("/wolf/cha.oedf"))
    );
    let status: serde_json::Value =
        serde_json::from_str(&td.platform().definitions_json()).unwrap();
    assert_eq!(status["installed"][0]["name"], "wolf/cha");
    assert_eq!(status["missing"], json!([]));
    // and the device decodes
    td.telegram("30 08 50 22 cc0c00 / 5300");
    assert!(
        td.values_json()["values"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["name"] == "outside_temp")
    );
}

#[test]
fn a_downloaded_definition_must_be_signed_by_a_trusted_key() {
    let td = TestDevice::new();
    // an upload may be anything the user chose, a download may not
    for file in [
        definition("wolf/cha"),
        signed_definition("wolf/cha", Signer::Other),
    ] {
        td.offer_definition("wolf/cha", &file);
        let devices = [device("heatpump", 0x08, Some("wolf/cha"))];
        td.call(|p| p.set_devices(&devices)).unwrap();
        td.run_for(10_000);
        let status: serde_json::Value =
            serde_json::from_str(&td.platform().definitions_json()).unwrap();
        assert_eq!(status["installed"], json!([]));
        assert_eq!(status["missing"], json!(["wolf/cha"]));
        assert_eq!(status["problems"][0]["name"], "wolf/cha");
    }
}

#[test]
fn definitions_of_the_catalog_can_be_downloaded_on_request() {
    let td = TestDevice::new();
    td.offer_definition("wolf/cha", &signed_definition("wolf/cha", Signer::Trusted));
    td.platform()
        .download_definitions(vec!["wolf/cha".to_string()])
        .unwrap();
    td.run_for(10_000);
    let status: serde_json::Value =
        serde_json::from_str(&td.platform().definitions_json()).unwrap();
    assert_eq!(status["installed"][0]["name"], "wolf/cha");
}
