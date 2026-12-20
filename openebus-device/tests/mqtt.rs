//! The MQTT client: settings, the connection to a broker (the test's
//! `MemNet` in broker mode), what it publishes and what it does when the
//! broker is gone.

use openebus_device::hal::NetError;
use openebus_device::mqtt::{MqttSettingsError, MqttSettingsUpdate, MqttState, MqttStatus};
use openebus_device::server::{Platform, SaveError};
use openebus_device::testkit::mqtt_packets::{Packet, packets, payload, publishes};
use openebus_device::testkit::{TestDevice, definition, device};

fn update(json: &str) -> MqttSettingsUpdate {
    serde_json::from_str(json).unwrap()
}

fn configure(td: &TestDevice, json: &str) -> MqttStatus {
    let update = update(json);
    td.call(|p| p.set_mqtt(&update)).expect("settings accepted")
}

/// MQTT on, with the broker at a name the `MemNet` answers to.
fn enable(td: &TestDevice) -> MqttStatus {
    configure(
        td,
        r#"{"enabled": true, "host": "broker.test", "port": 1883}"#,
    )
}

fn state(td: &TestDevice) -> MqttState {
    td.platform().mqtt().state
}

/// A device that is bound to a heat pump that has sent two values.
fn with_values(td: &TestDevice) {
    let file = definition("wolf/cha");
    td.call(|p| p.install_definition(&file)).unwrap();
    let devices = [device("heatpump", 0x08, Some("wolf/cha"))];
    td.call(|p| p.set_devices(&devices)).unwrap();
    td.telegram("30 08 50 22 cc0e00 / f401");
    td.telegram("30 08 50 22 cc0d00 / 2c01");
}

#[test]
fn mqtt_is_off_until_it_is_set_up() {
    let td = TestDevice::new();
    let s = td.platform().mqtt();
    assert!(!s.enabled);
    assert_eq!(s.state, MqttState::Off);
    assert_eq!(s.port, 1883);
    assert_eq!(s.base_topic, "ebus");
    td.run_for(60_000);
    assert_eq!(td.net().connections(), 0);
}

#[test]
fn the_password_is_stored_and_used_but_never_returned() {
    let td = TestDevice::new();
    td.net().broker(0);
    let s = configure(
        &td,
        r#"{"enabled": true, "host": "broker.test", "username": "me", "password": "hunter2-secret"}"#,
    );
    assert!(s.password_set);
    assert_eq!(s.username, "me");
    for status in [s, td.platform().mqtt()] {
        let json = serde_json::to_string(&status).unwrap();
        assert!(!json.contains("hunter2"), "{json}");
    }
    td.run_for(1000);
    // the broker got it
    match &packets(td.net(), 0)[0] {
        Packet::Connect {
            username, password, ..
        } => {
            assert_eq!(username.as_deref(), Some("me"));
            assert_eq!(password.as_deref(), Some("hunter2-secret"));
        }
        other => panic!("{other:?}"),
    }
    // a settings change without a password keeps it
    configure(&td, r#"{"base_topic": "home/e"}"#);
    assert!(td.platform().mqtt().password_set);
}

#[test]
fn invalid_settings_are_refused_with_the_reason() {
    let td = TestDevice::new();
    let refused = |json: &str| {
        let update = update(json);
        td.call(|p| p.set_mqtt(&update)).unwrap_err()
    };
    assert_eq!(
        refused(r#"{"port": 0}"#),
        SaveError::Invalid(MqttSettingsError::Port)
    );
    assert_eq!(
        refused(r#"{"enabled": true}"#),
        SaveError::Invalid(MqttSettingsError::NoHost)
    );
    assert_eq!(
        refused(r#"{"host": "not a host!"}"#),
        SaveError::Invalid(MqttSettingsError::Host)
    );
    assert!(!td.platform().mqtt().enabled, "nothing was taken");

    td.set_storage_failing(true);
    assert_eq!(refused(r#"{"port": 1884}"#), SaveError::Storage);
}

#[test]
fn the_settings_are_kept_over_a_reboot_and_a_running_client_starts_again() {
    let mut td = TestDevice::new();
    td.net().broker(0);
    configure(
        &td,
        r#"{"enabled": true, "host": "broker.test", "port": 1884, "base_topic": "home/e", "password": "x"}"#,
    );
    td.run_for(1000);
    assert_eq!(state(&td), MqttState::Connected);

    td.reboot();
    let s = td.platform().mqtt();
    assert!(s.enabled && s.password_set);
    assert_eq!((s.host.as_str(), s.port), ("broker.test", 1884));
    assert_eq!(s.base_topic, "home/e");
    td.run_for(1000);
    assert_eq!(state(&td), MqttState::Connected, "connected by itself");
    assert_eq!(td.net().connections(), 2);
}

#[test]
fn it_connects_with_a_last_will_and_says_it_is_online() {
    let td = TestDevice::new();
    td.net().broker(0);
    enable(&td);
    td.run_for(1000);

    let sent = packets(td.net(), 0);
    let Packet::Connect {
        client_id,
        will,
        keep_alive,
        ..
    } = &sent[0]
    else {
        panic!("{:?}", sent[0]);
    };
    assert_eq!(client_id, "openebus-000001");
    assert!(*keep_alive > 0);
    // retained: whoever subscribes later sees whether the adapter is there
    assert_eq!(
        will.as_ref().unwrap(),
        &("ebus/status".to_string(), "offline".to_string(), 1, true)
    );
    assert_eq!(
        sent[1],
        Packet::Publish {
            topic: "ebus/status".into(),
            payload: "online".into(),
            qos: 0,
            retain: true,
        }
    );
    let s = td.platform().mqtt();
    assert_eq!(s.state, MqttState::Connected);
    assert!(s.last_error.is_none());
}

#[test]
fn turning_mqtt_off_says_goodbye_the_clean_way() {
    let td = TestDevice::new();
    td.net().broker(0);
    enable(&td);
    td.run_for(1000);
    configure(&td, r#"{"enabled": false}"#);
    td.run_for(1000);

    let sent = packets(td.net(), 0);
    assert_eq!(payload(&sent, "ebus/status"), Some("offline"));
    assert!(sent.contains(&Packet::Disconnect));
    assert_eq!(state(&td), MqttState::Off);
}

#[test]
fn values_and_their_discovery_are_published_after_telegrams() {
    let td = TestDevice::new();
    td.net().broker(0);
    with_values(&td);
    enable(&td);
    td.run_for(5000);

    let sent = packets(td.net(), 0);
    assert_eq!(payload(&sent, "ebus/heatpump/water_temp"), Some("50"));
    assert_eq!(payload(&sent, "ebus/heatpump/flow_temp"), Some("30"));
    // Home Assistant finds the sensors by itself
    let discovery: Vec<_> = publishes(&sent)
        .into_iter()
        .filter(|(t, _)| t.starts_with("homeassistant/sensor/") && t.ends_with("/config"))
        .collect();
    assert!(!discovery.is_empty(), "{:?}", publishes(&sent));
    let config: serde_json::Value = serde_json::from_str(discovery[0].1).unwrap();
    assert!(
        config["state_topic"]
            .as_str()
            .unwrap()
            .starts_with("ebus/heatpump/")
    );
    // everything is retained with QoS 0
    for p in &sent[1..] {
        if let Packet::Publish {
            qos, retain, topic, ..
        } = p
        {
            assert!(*retain && *qos == 0, "{topic}");
        }
    }
}

#[test]
fn a_new_telegram_value_is_published_while_connected() {
    let td = TestDevice::new();
    td.net().broker(0);
    with_values(&td);
    enable(&td);
    td.run_for(5000);
    let published = td.platform().mqtt().published;
    td.telegram("30 08 50 22 cc0d00 / 2d01");
    td.run_for(5000);
    let sent = packets(td.net(), 0);
    assert_eq!(payload(&sent, "ebus/heatpump/flow_temp"), Some("30.1"));
    assert!(
        td.platform().mqtt().published > published,
        "the status counts it"
    );
}

#[test]
fn discovery_can_be_switched_off() {
    let td = TestDevice::new();
    td.net().broker(0);
    with_values(&td);
    configure(&td, r#"{"discovery": false}"#);
    enable(&td);
    td.run_for(5000);
    let sent = packets(td.net(), 0);
    assert!(payload(&sent, "ebus/heatpump/water_temp").is_some());
    assert!(
        publishes(&sent)
            .iter()
            .all(|(t, _)| !t.starts_with("homeassistant/"))
    );
}

#[test]
fn when_the_broker_drops_the_connection_it_reconnects_and_publishes_everything_again() {
    let td = TestDevice::new();
    td.net().broker(0);
    with_values(&td);
    enable(&td);
    td.run_for(5000);
    assert_eq!(td.net().connections(), 1);

    td.net().drop_connections();
    td.run_for(5000);
    assert_eq!(td.net().connections(), 2);
    let second = packets(td.net(), 1);
    assert!(matches!(second[0], Packet::Connect { .. }));
    assert_eq!(payload(&second, "ebus/status"), Some("online"));
    assert_eq!(payload(&second, "ebus/heatpump/water_temp"), Some("50"));
    assert!(
        publishes(&second)
            .iter()
            .any(|(t, _)| t.starts_with("homeassistant/")),
        "discovery again too: the broker may have lost its retained messages"
    );
    assert_eq!(state(&td), MqttState::Connected);
}

#[test]
fn changed_settings_reconnect_with_the_new_ones_and_leave_the_old_connection_cleanly() {
    let td = TestDevice::new();
    td.net().broker(0);
    with_values(&td);
    enable(&td);
    td.run_for(5000);

    configure(&td, r#"{"base_topic": "home/e"}"#);
    td.run_for(5000);
    assert_eq!(td.net().connections(), 2);
    assert!(packets(td.net(), 0).contains(&Packet::Disconnect));
    let second = packets(td.net(), 1);
    assert_eq!(payload(&second, "home/e/status"), Some("online"));
    assert_eq!(payload(&second, "home/e/heatpump/water_temp"), Some("50"));

    // saving the same again keeps the connection
    configure(&td, r#"{"base_topic": "home/e"}"#);
    td.run_for(5000);
    assert_eq!(td.net().connections(), 2);
}

#[test]
fn an_unreachable_broker_is_an_error_state_and_a_working_one_is_used_at_once_after_a_change() {
    let td = TestDevice::new();
    td.net().fail_connect(Some(NetError::Connect));
    enable(&td);
    td.run_for(500);
    let s = td.platform().mqtt();
    assert_eq!(s.state, MqttState::Error);
    assert_eq!(s.last_error.as_deref(), Some("broker not reachable"));
    assert_eq!(s.published, 0);
    assert!(s.connected_s.is_none());

    // a change retries without waiting for the backoff
    td.net().fail_connect(None);
    td.net().broker(0);
    configure(&td, r#"{"port": 1884}"#);
    td.run_for(500);
    assert_eq!(state(&td), MqttState::Connected);
    assert!(td.platform().mqtt().last_error.is_none());
}

#[test]
fn a_refused_connection_is_retried_with_a_growing_backoff() {
    let td = TestDevice::new();
    td.net().broker(5); // not authorized
    enable(&td);
    td.run_for(500);
    assert_eq!(td.net().connections(), 1);
    let s = td.platform().mqtt();
    assert_eq!(s.state, MqttState::Error);
    assert!(s.last_error.unwrap().starts_with("broker refused: "));

    // attempts 1 s, 2 s and 4 s after the failures: at about 1, 3 and 7 s
    // (each attempt takes a moment too)
    let start = td.now_ms() - 500;
    for (at_ms, attempts) in [(1_500, 2), (2_900, 2), (3_600, 3), (6_800, 3), (7_800, 4)] {
        td.run_for(at_ms - (td.now_ms() - start));
        assert_eq!(td.net().connections(), attempts, "at {at_ms} ms");
    }

    // a working broker is found at the next attempt
    td.net().broker(0);
    td.run_for(9_000);
    assert_eq!(state(&td), MqttState::Connected);
}
