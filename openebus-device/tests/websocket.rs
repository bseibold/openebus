//! The WebSocket API (`/ws`) of the device: the greeting, the telegrams of
//! the bus as events, settings and sending, and logging in over the socket.

use openebus_api::auth::Challenge;
use openebus_device::server::{PasswordOp, Platform};
use openebus_device::testkit::{TestDevice, VERSION, cookie, login_proof};
use serde_json::{Value, json};

const PASSWORD: &str = "correct horse";

fn with_password() -> TestDevice {
    let td = TestDevice::new();
    let by = td.call(|p| p.caller(None, None));
    td.call(|p| p.set_password(PasswordOp::Plain(PASSWORD.into()), &by))
        .unwrap();
    td
}

fn last(messages: &[Value], kind: &str) -> Value {
    messages
        .iter()
        .rev()
        .find(|m| m["type"] == kind)
        .unwrap_or_else(|| panic!("no {kind} in {messages:?}"))
        .clone()
}

fn retries(td: &TestDevice) -> u8 {
    td.platform().with_status(|info| info.config.retries)
}

#[test]
fn a_client_is_greeted_with_the_firmware_the_board_and_the_settings() {
    let td = TestDevice::new();
    let ws = td.websocket(None, false);
    assert!(ws.head().starts_with("HTTP/1.1 101"), "{}", ws.head());
    let hello = last(&ws.messages(), "hello");
    assert_eq!(hello["firmware"], VERSION);
    assert_eq!(hello["board"], "Kit board");
    assert_eq!(hello["config"]["retries"], 3);
    assert_eq!(hello["login_required"], false);
    assert_eq!(td.bus_sessions(), 1);
}

#[test]
fn telegrams_of_the_bus_arrive_as_events() {
    let td = TestDevice::new();
    let ws = td.websocket(None, false);
    ws.new_messages();
    td.telegram("30 08 50 22 cc0c00 / 5300");
    td.run_for(0);
    let events = ws.new_messages();
    assert_eq!(events.len(), 1, "{events:?}");
    let t = &events[0];
    assert_eq!(t["type"], "telegram");
    assert_eq!(t["src"], "30");
    assert_eq!(t["dst"], "08");
    assert_eq!(t["data"], "cc0c00");
    assert_eq!(t["response"], "5300");
}

#[test]
fn every_client_gets_every_telegram() {
    let td = TestDevice::new();
    let a = td.websocket(None, false);
    let b = td.websocket(None, false);
    td.telegram("10 fe 07 00 0008301512281106 26");
    td.run_for(0);
    for ws in [&a, &b] {
        assert!(ws.types().contains(&"telegram".to_string()));
    }
}

#[test]
fn a_client_that_hangs_up_is_forgotten() {
    let td = TestDevice::new();
    let ws = td.websocket(None, false);
    assert_eq!(td.bus_sessions(), 1);
    ws.hang_up();
    td.run_for(0);
    assert_eq!(td.bus_sessions(), 0);
}

#[test]
fn settings_changed_over_the_socket_are_the_devices_settings() {
    let td = TestDevice::new();
    let ws = td.websocket(None, false);
    ws.send(r#"{"type":"set_config","retries":6}"#);
    td.run_for(0);
    assert_eq!(last(&ws.messages(), "config")["retries"], 6);
    assert_eq!(retries(&td), 6);
}

#[test]
fn a_send_request_goes_to_the_bus_driver_and_is_answered() {
    let td = TestDevice::new();
    let ws = td.websocket(None, false);
    ws.send(r#"{"type":"send","id":7,"dst":"08","pb":"50","sb":"22","data":"cc0c00"}"#);
    td.run_for(0);
    let requests = td.bus_requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].id, 7);
    assert_eq!(requests[0].request.dst, 0x08);
    assert_eq!(last(&ws.messages(), "result")["id"], 7);
}

#[test]
fn with_a_password_a_client_must_log_in_before_it_changes_anything() {
    let td = with_password();
    let ws = td.websocket(None, false);
    assert_eq!(last(&ws.messages(), "hello")["login_required"], true);

    ws.send(r#"{"type":"set_config","retries":6}"#);
    td.run_for(0);
    let refused = last(&ws.messages(), "error");
    assert_eq!(refused["error"], "unauthorized");
    assert_eq!(retries(&td), 3);

    // the challenge and the proof of the password: it is never sent
    ws.send(r#"{"type":"login_challenge"}"#);
    td.run_for(0);
    let c: Challenge = serde_json::from_value(last(&ws.messages(), "challenge")).unwrap();
    let message =
        json!({"type": "login_proof", "nonce": c.nonce, "proof": login_proof(&c, PASSWORD)});
    ws.send(&message.to_string());
    td.run_for(0);
    ws.send(r#"{"type":"set_config","retries":6}"#);
    td.run_for(0);
    assert_eq!(retries(&td), 6);
}

#[test]
fn a_wrong_password_over_the_socket_is_refused() {
    let td = with_password();
    let ws = td.websocket(None, false);
    ws.send(r#"{"type":"login","password":"wrong horse"}"#);
    // a wrong password is answered after a second, against guessing
    td.run_for(1_500);
    assert_eq!(last(&ws.messages(), "error")["error"], "unauthorized");
    ws.send(r#"{"type":"set_config","retries":6}"#);
    td.run_for(0);
    assert_eq!(retries(&td), 3);
}

#[test]
fn a_client_with_a_session_cookie_needs_no_login() {
    let td = with_password();
    assert!(td.call(|p| p.check_plain(PASSWORD)));
    let id = td.platform().new_session();
    let _ = cookie(&id);
    let ws = td.websocket(Some(id), false);
    ws.send(r#"{"type":"set_config","retries":6}"#);
    td.run_for(0);
    assert_eq!(retries(&td), 6);
}

#[test]
fn the_session_of_the_socket_ending_takes_the_rights_with_it() {
    let td = with_password();
    assert!(td.call(|p| p.check_plain(PASSWORD)));
    let id = td.platform().new_session();
    let ws = td.websocket(Some(id), false);
    td.platform().logout(&id);
    ws.send(r#"{"type":"set_config","retries":6}"#);
    td.run_for(0);
    assert_eq!(retries(&td), 3);
}

#[test]
fn a_client_with_basic_authentication_on_the_upgrade_needs_no_login() {
    let td = with_password();
    let ws = td.websocket(None, true);
    ws.send(r#"{"type":"set_config","retries":6}"#);
    td.run_for(0);
    assert_eq!(retries(&td), 6);
}
