extern crate std;
use std::string::ToString;
use std::vec;

use ebus_protocol::{Telegram, decode_frame, encode::encode_command, symbols::ACK};
use serde_json::{from_str, json, to_value};

use super::*;

#[test]
fn hex_parsing() {
    assert_eq!(parse_hex(""), Some(vec![]));
    assert_eq!(parse_hex("0aFf"), Some(vec![0x0a, 0xff]));
    assert_eq!(parse_hex("0"), None);
    assert_eq!(parse_hex("zz"), None);
    assert_eq!(parse_hex("+1"), None);
}

#[test]
fn send_round_trip() {
    let text = r#"{"type":"send","id":7,"dst":"08","pb":"07","sb":"04","data":"0D01"}"#;
    let msg: ToDevice = from_str(text).unwrap();
    assert_eq!(
        msg,
        ToDevice::Send {
            id: 7,
            dst: Byte(0x08),
            pb: Byte(0x07),
            sb: Byte(0x04),
            data: Hex(vec![0x0d, 0x01]),
        }
    );
    assert_eq!(
        to_value(&msg).unwrap(),
        json!({"type":"send","id":7,"dst":"08","pb":"07","sb":"04","data":"0d01"})
    );
}

#[test]
fn send_without_data() {
    let msg: ToDevice =
        from_str(r#"{"type":"send","id":1,"dst":"fe","pb":"07","sb":"fe"}"#).unwrap();
    let ToDevice::Send { data, .. } = msg else {
        panic!()
    };
    assert!(data.0.is_empty());
}

#[test]
fn invalid_bytes_rejected() {
    for text in [
        r#"{"type":"send","id":1,"dst":"8","pb":"07","sb":"04"}"#,
        r#"{"type":"send","id":1,"dst":"0808","pb":"07","sb":"04"}"#,
        r#"{"type":"send","id":1,"dst":"08","pb":"07","sb":"04","data":"abc"}"#,
        r#"{"type":"nonsense"}"#,
    ] {
        assert!(from_str::<ToDevice>(text).is_err(), "{text}");
    }
}

#[test]
fn config_messages() {
    let get: ToDevice = from_str(r#"{"type":"get_config"}"#).unwrap();
    assert_eq!(get, ToDevice::GetConfig);

    let set: ToDevice = from_str(r#"{"type":"set_config","tx_enabled":true}"#).unwrap();
    let ToDevice::SetConfig(update) = set else {
        panic!()
    };
    assert_eq!(
        update,
        ConfigUpdate {
            tx_enabled: Some(true),
            ..Default::default()
        }
    );

    let config = Config {
        address: Byte(0xff),
        tx_enabled: false,
        lockout: 3,
        retries: 3,
    };
    assert_eq!(
        to_value(FromDevice::Config(config)).unwrap(),
        json!({"type":"config","address":"ff","tx_enabled":false,"lockout":3,"retries":3})
    );
}

#[test]
fn config_validation() {
    let config = Config {
        address: Byte(0xff),
        tx_enabled: false,
        lockout: 3,
        retries: 3,
    };
    let update = |address, lockout| ConfigUpdate {
        address,
        lockout,
        ..Default::default()
    };
    assert_eq!(
        config
            .apply(&update(Some(Byte(0x31)), None))
            .unwrap()
            .address,
        Byte(0x31)
    );
    // not a master address
    assert_eq!(
        config.apply(&update(Some(Byte(0x08)), None)),
        Err(ErrorCode::Invalid)
    );
    assert_eq!(
        config.apply(&update(None, Some(26))),
        Err(ErrorCode::Invalid)
    );
}

#[test]
fn telegram_message() {
    let request = Request::new(0x08, 0xb5, 0x09, &[0x0d]).unwrap();
    let mut raw = encode_command(0x31, &request).as_slice().to_vec();
    raw.push(ACK);
    raw.extend(
        ebus_protocol::encode::encode_response(&Payload::try_from(&[0x34, 0x12][..]).unwrap())
            .as_slice(),
    );
    raw.push(ACK);
    let telegram: Telegram = decode_frame(&raw).unwrap();

    let msg = FromDevice::Telegram(TelegramMsg::new(&telegram, 1234));
    let value = to_value(&msg).unwrap();
    assert_eq!(
        value,
        json!({"type":"telegram","ts":1234,"src":"31","dst":"08","pb":"b5","sb":"09","data":"0d","response":"3412"})
    );
    assert_eq!(serde_json::from_value::<FromDevice>(value).unwrap(), msg);
}

#[test]
fn result_messages() {
    let payload = Payload::try_from(&[0x0a][..]).unwrap();
    assert_eq!(
        to_value(FromDevice::Result(ResultMsg::ok(7, Some(&payload)))).unwrap(),
        json!({"type":"result","id":7,"ok":true,"response":"0a"})
    );
    assert_eq!(
        to_value(FromDevice::Result(ResultMsg::ok(8, None))).unwrap(),
        json!({"type":"result","id":8,"ok":true})
    );
    assert_eq!(
        to_value(FromDevice::Result(ResultMsg::err(9, TxError::Nak.into()))).unwrap(),
        json!({"type":"result","id":9,"ok":false,"error":"nak"})
    );
}

#[test]
fn hello_and_status() {
    let hello = FromDevice::Hello {
        protocol: PROTOCOL_VERSION,
        firmware: "0.2.0".to_string(),
        board: "test".to_string(),
        config: Config {
            address: Byte(0xff),
            tx_enabled: false,
            lockout: 3,
            retries: 3,
        },
        login_required: true,
    };
    let text = serde_json::to_string(&hello).unwrap();
    assert!(text.starts_with(r#"{"type":"hello","protocol":1,"#));
    assert_eq!(from_str::<FromDevice>(&text).unwrap(), hello);
    assert_eq!(
        to_value(FromDevice::Status { signal: true }).unwrap(),
        json!({"type":"status","signal":true})
    );
}
