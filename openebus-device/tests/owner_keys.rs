//! Owner keys: signing keys the owner trusts besides those built into the
//! firmware. Adding one needs the press of the button, so that a stolen
//! password is not enough to make the adapter run someone else's firmware.

use openebus_api::auth::hex;
use openebus_device::ownerkeys::{OwnerKeyError, SLOTS};
use openebus_device::server::Platform;
use openebus_device::testkit::{Request, Signer, TestDevice};
use serde_json::json;

/// `POST /api/owner-keys` adding `signer`'s key as `name`.
fn add_request(signer: Signer, name: &str) -> Request {
    Request::post(
        "/api/owner-keys",
        &json!({"add": {"id": hex(&signer.key_id()), "name": name}}).to_string(),
    )
}

fn names(td: &TestDevice) -> Vec<String> {
    td.platform()
        .owner_keys()
        .into_iter()
        .map(|(_, k)| k.name)
        .collect()
}

#[test]
fn a_new_adapter_has_only_the_keys_of_the_firmware() {
    let td = TestDevice::new();
    assert!(td.platform().owner_keys().is_empty());
    assert_eq!(td.platform().builtin_key_names(), ["maker"]);
}

#[test]
fn adding_a_key_waits_for_the_button_and_is_refused_without_the_press() {
    let td = TestDevice::new();
    let before = td.now_ms();
    let reply = td.request(&add_request(Signer::Other, "laptop"));
    assert_eq!(reply.status, 403, "{}", reply.text());
    assert!(td.platform().owner_keys().is_empty());
    assert!(
        td.now_ms() - before >= 60_000,
        "the owner has a minute to press"
    );
}

#[test]
fn adding_a_key_succeeds_when_the_owner_presses_the_button() {
    let td = TestDevice::new();
    td.press_button_in(5_000);
    let reply = td.request(&add_request(Signer::Other, "laptop"));
    assert_eq!(reply.status, 200, "{}", reply.text());
    assert_eq!(reply.json()["slot"], 0);
    assert_eq!(names(&td), ["laptop"]);
    let keys = td.platform().owner_keys();
    assert_eq!(keys[0].1.id, Signer::Other.key_id());
}

#[test]
fn a_press_before_the_request_does_not_count() {
    // the button must be pressed in answer to the request, not earlier
    let td = TestDevice::new();
    td.press_button();
    let reply = td.request(&add_request(Signer::Other, "laptop"));
    assert_eq!(reply.status, 403);
}

#[test]
fn the_keys_are_listed_with_the_names_of_the_built_in_ones_and_the_slots() {
    let td = TestDevice::new();
    td.press_button_in(1);
    td.request(&add_request(Signer::Other, "laptop"));
    let reply = td.request(&Request::get("/api/owner-keys"));
    let json = reply.json();
    assert_eq!(json["builtin"], json!(["maker"]));
    assert_eq!(json["slots"], SLOTS);
    assert_eq!(json["keys"][0]["name"], "laptop");
    assert_eq!(json["keys"][0]["id"], hex(&Signer::Other.key_id()));
}

#[test]
fn a_key_is_kept_over_a_reboot() {
    let mut td = TestDevice::new();
    td.press_button_in(1);
    assert_eq!(
        td.request(&add_request(Signer::Other, "laptop")).status,
        200
    );
    td.reboot();
    assert_eq!(names(&td), ["laptop"]);
}

#[test]
fn a_key_that_is_trusted_already_is_refused_before_the_button_is_asked() {
    let td = TestDevice::new();
    // the key of the firmware
    let id = Signer::Trusted.key_id();
    assert_eq!(
        td.platform().check_owner_key(&id, "again"),
        Err(OwnerKeyError::AlreadyTrusted)
    );
    let before = td.now_ms();
    let reply = td.request(&add_request(Signer::Trusted, "again"));
    assert_eq!(reply.status, 400, "{}", reply.text());
    assert_eq!(td.now_ms(), before, "no waiting for a press");

    // an owner key added before
    td.press_button_in(1);
    td.request(&add_request(Signer::Other, "laptop"));
    let reply = td.request(&add_request(Signer::Other, "second name"));
    assert_eq!(reply.status, 400);
    assert_eq!(names(&td), ["laptop"]);
}

#[test]
fn a_key_with_a_bad_name_or_id_is_refused() {
    let td = TestDevice::new();
    assert_eq!(
        td.platform().check_owner_key(&Signer::Other.key_id(), ""),
        Err(OwnerKeyError::BadName)
    );
    let reply = td.request(&Request::post(
        "/api/owner-keys",
        r#"{"add":{"id":"abcd","name":"x"}}"#,
    ));
    assert_eq!(reply.status, 400);
}

#[test]
fn a_removed_key_is_no_longer_trusted_and_stays_removed() {
    let mut td = TestDevice::new();
    td.press_button_in(1);
    td.request(&add_request(Signer::Other, "laptop"));

    // removing needs no button: it only reduces what is trusted
    let reply = td.request(&Request::post("/api/owner-keys", r#"{"remove":0}"#));
    assert_eq!(reply.status, 200, "{}", reply.text());
    assert!(td.platform().owner_keys().is_empty());
    td.reboot();
    assert!(td.platform().owner_keys().is_empty());
}

#[test]
fn removing_an_empty_slot_is_refused() {
    let td = TestDevice::new();
    let reply = td.request(&Request::post("/api/owner-keys", r#"{"remove":1}"#));
    assert_eq!(reply.status, 400);
}

#[test]
fn the_slots_run_out() {
    let td = TestDevice::new();
    for i in 0..SLOTS {
        let id = [i as u8 + 1; 32];
        td.press_button_in(1);
        let body = json!({"add": {"id": hex(&id), "name": format!("key {i}")}});
        let reply = td.request(&Request::post("/api/owner-keys", &body.to_string()));
        assert_eq!(reply.status, 200);
    }
    assert_eq!(
        td.platform().check_owner_key(&[0xee; 32], "one too many"),
        Err(OwnerKeyError::Full)
    );
}

#[test]
fn the_status_lists_the_trusted_keys_by_name_the_owner_ones_marked() {
    let td = TestDevice::new();
    td.press_button_in(1);
    td.request(&add_request(Signer::Other, "laptop"));
    let names = td.platform().with_status(|info| {
        info.trusted_names
            .iter()
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
    });
    assert_eq!(names[0], "maker");
    assert!(names.contains(&"owner: laptop".to_string()), "{names:?}");
}

#[test]
fn a_change_of_keys_needs_the_password_once_one_is_set() {
    let td = TestDevice::new();
    let by = td.call(|p| p.caller(None, None));
    td.call(|p| {
        p.set_password(
            openebus_device::server::PasswordOp::Plain("correct horse".into()),
            &by,
        )
    })
    .unwrap();
    let reply = td.request(&add_request(Signer::Other, "laptop"));
    assert_eq!(reply.status, 401);
    td.press_button_in(1);
    let reply = td.request(&add_request(Signer::Other, "laptop").basic("correct horse"));
    assert_eq!(reply.status, 200);
}
