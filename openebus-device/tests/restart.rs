//! What asks the adapter to restart, and when it refuses to: the answer is
//! sent first, nothing restarts while a new firmware is on trial (the
//! previous firmware is the rollback target), and what a factory reset
//! leaves.

use openebus_api::Byte;
use openebus_device::server::{Platform, trial_refusal};
use openebus_device::testkit::{Request, TestDevice, definition, device};
use serde_json::json;

fn status_ssid(td: &TestDevice) -> Option<String> {
    td.platform().ssid()
}

fn config(td: &TestDevice) -> openebus_api::Config {
    td.platform().with_status(|info| info.config)
}

#[test]
fn a_reboot_is_answered_and_then_the_adapter_restarts() {
    let mut td = TestDevice::new();
    let reply = td.request_restart(&Request::post("/api/reboot", "{}"));
    assert_eq!(reply.status, 200);
    assert_eq!(reply.json()["restart"], true);
    assert_eq!(td.restarts(), 1);
    td.reboot();
    assert_eq!(td.restarts(), 1, "the next boot has not restarted yet");
}

#[test]
fn the_restart_waits_for_the_answer_to_leave() {
    let td = TestDevice::new();
    let before = td.now_ms();
    td.request_restart(&Request::post("/api/reboot", "{}"));
    assert!(td.now_ms() - before >= 200);
}

#[test]
fn a_restart_of_the_device_itself_is_counted_and_nothing_runs_until_the_reboot() {
    let mut td = TestDevice::new();
    td.expect_restart(|p| p.restart());
    assert_eq!(td.restarts(), 1);
    td.reboot();
    td.run_for(1000);
}

#[test]
fn saving_wifi_stores_the_network_and_restarts_to_join_it() {
    let td = TestDevice::new();
    let body = json!({"ssid": "new-net", "password": "wifi password"}).to_string();
    let reply = td.request_restart(&Request::post("/api/wifi", &body));
    assert_eq!(reply.status, 200);
    assert_eq!(status_ssid(&td).as_deref(), Some("new-net"));
}

#[test]
fn wifi_without_a_network_name_is_refused_and_does_not_restart() {
    let td = TestDevice::new();
    let reply = td.request(&Request::post(
        "/api/wifi",
        r#"{"ssid": "", "password": "x"}"#,
    ));
    assert_eq!(reply.status, 400);
    assert_eq!(td.restarts(), 0);
    assert_eq!(status_ssid(&td).as_deref(), Some("kit-net"));
}

#[test]
fn forgetting_wifi_restarts_into_the_setup_access_point() {
    let td = TestDevice::new();
    let reply = td.request_restart(&Request::post("/api/wifi/forget", "{}"));
    assert_eq!(reply.status, 200);
    assert_eq!(status_ssid(&td), None);
}

#[test]
fn a_factory_reset_deletes_the_settings_and_the_definitions_and_restarts() {
    let mut td = TestDevice::new();
    // something of everything
    let update = openebus_api::ConfigUpdate {
        address: Some(Byte(0x30)),
        ..Default::default()
    };
    td.call(|p| p.set_config(&update)).unwrap();
    let file = definition("wolf/cha");
    td.call(|p| p.install_definition(&file)).unwrap();
    let devices = [device("heatpump", 0x08, Some("wolf/cha"))];
    td.call(|p| p.set_devices(&devices)).unwrap();
    td.call(|p| p.set_allow_plain(false)).unwrap();

    let reply = td.request_restart(&Request::post("/api/factory-reset", "{}"));
    assert_eq!(reply.status, 200);
    td.reboot();

    assert_eq!(config(&td).address, Byte(0xFF), "default settings");
    assert!(td.platform().devices().is_empty());
    assert!(td.platform().allow_plain());
    let status: serde_json::Value =
        serde_json::from_str(&td.platform().definitions_json()).unwrap();
    assert_eq!(status["installed"], json!([]), "erased at the restart");
    assert_eq!(td.mem().defs_used_sectors(), 0);
    assert_eq!(
        status_ssid(&td),
        None,
        "the saved WiFi network goes too (without keep_wifi)"
    );
}

#[test]
fn a_factory_reset_can_keep_the_wifi_network() {
    let mut td = TestDevice::new();
    td.request_restart(&Request::post(
        "/api/factory-reset",
        r#"{"keep_wifi": true}"#,
    ));
    td.reboot();
    assert_eq!(status_ssid(&td).as_deref(), Some("kit-net"));
}

#[test]
fn a_factory_reset_also_removes_the_password() {
    let mut td = TestDevice::new();
    let by = td.call(|p| p.caller(None, None));
    td.call(|p| {
        p.set_password(
            openebus_device::server::PasswordOp::Plain("correct horse".into()),
            &by,
        )
    })
    .unwrap();
    let reply =
        td.request_restart(&Request::post("/api/factory-reset", "{}").basic("correct horse"));
    assert_eq!(reply.status, 200);
    td.reboot();
    assert!(!td.platform().password_set());
}

#[test]
fn restarting_needs_the_password_once_one_is_set() {
    let td = TestDevice::new();
    let by = td.call(|p| p.caller(None, None));
    td.call(|p| {
        p.set_password(
            openebus_device::server::PasswordOp::Plain("correct horse".into()),
            &by,
        )
    })
    .unwrap();
    for path in ["/api/reboot", "/api/wifi/forget", "/api/factory-reset"] {
        let reply = td.request(&Request::post(path, "{}"));
        assert_eq!(reply.status, 401, "{path}");
    }
    assert_eq!(td.restarts(), 0);
}

#[test]
fn everything_that_restarts_is_refused_while_a_new_firmware_is_on_trial() {
    let td = TestDevice::new();
    td.set_trial(Some(120));
    let wifi = json!({"ssid": "new-net", "password": "x"}).to_string();
    for (path, body) in [
        ("/api/reboot", "{}".to_string()),
        ("/api/wifi", wifi),
        ("/api/wifi/forget", "{}".to_string()),
        ("/api/factory-reset", "{}".to_string()),
    ] {
        let reply = td.request(&Request::post(path, &body));
        assert_eq!(reply.status, 409, "{path}");
        assert_eq!(reply.json()["error"], trial_refusal(120), "{path}");
    }
    assert_eq!(td.restarts(), 0);
    assert_eq!(
        status_ssid(&td).as_deref(),
        Some("kit-net"),
        "nothing was changed"
    );
}

#[test]
fn a_firmware_upload_is_refused_during_the_trial_in_the_uploaders_format() {
    let td = TestDevice::new();
    td.set_trial(Some(45));
    let reply = td.request(&Request::post("/update?size=10&crc=0", ""));
    assert_eq!(reply.status, 409);
    assert_eq!(reply.text(), format!("ERROR:{}\n", trial_refusal(45)));
}

#[test]
fn restarts_are_allowed_again_when_the_trial_is_over() {
    let td = TestDevice::new();
    td.set_trial(Some(5));
    assert_eq!(td.request(&Request::post("/api/reboot", "{}")).status, 409);
    td.set_trial(None);
    td.request_restart(&Request::post("/api/reboot", "{}"));
    assert_eq!(td.restarts(), 1);
}

#[test]
fn the_status_shows_the_trial_and_the_last_rollback_until_it_is_dismissed() {
    let td = TestDevice::new();
    td.set_trial(Some(90));
    td.set_rolled_back(Some(1_700_000_000));
    assert_eq!(td.platform().trial_remaining(), Some(90));
    let (trial, rollback) = td.platform().with_status(|info| {
        (
            info.rollback.trial.clone(),
            info.rollback.last_rollback.clone(),
        )
    });
    assert_eq!(trial.unwrap().deadline_s, 90);
    assert!(rollback.is_some());

    td.call(|p| p.dismiss_rollback());
    let rollback = td
        .platform()
        .with_status(|info| info.rollback.last_rollback.clone());
    assert!(rollback.is_none(), "dismissed");
}

#[test]
fn dismissing_the_rollback_is_a_request_that_needs_no_restart() {
    let td = TestDevice::new();
    td.set_rolled_back(Some(1_700_000_000));
    let reply = td.request(&Request::post("/api/rollback/dismiss", "{}"));
    assert_eq!(reply.status, 200);
    assert_eq!(td.restarts(), 0);
    assert!(
        td.platform()
            .with_status(|info| info.rollback.last_rollback.is_none())
    );
}
