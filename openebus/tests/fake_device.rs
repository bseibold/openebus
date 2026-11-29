//! The client against an in-process fake device speaking the WebSocket protocol.

use futures_util::{SinkExt, StreamExt};
use openebus::{Byte, Client, ConfigUpdate, Error, ErrorCode, Event, Request};
use openebus_api::{Config, FromDevice, Hex, PROTOCOL_VERSION, ResultMsg, TelegramMsg, ToDevice};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

/// Starts a fake device; returns its URL.
async fn fake_device() -> String {
    fake_device_with(true).await
}

/// The fake device's password key (scheme, salt, iterations of its challenge).
fn fake_key() -> [u8; 32] {
    openebus_api::auth::derive(
        openebus_api::auth::Scheme::Pbkdf2,
        "secret12",
        &[5; 16],
        1000,
    )
}
const FAKE_NONCE: [u8; 16] = [6; 16];

/// A fake device; `challenges`: it knows the login challenge (else it is an
/// older firmware that answers it with an error).
async fn fake_device_with(challenges: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let mut config = Config {
            address: Byte(0xff),
            tx_enabled: false,
            lockout: 3,
            retries: 3,
        };
        let send = |msg: FromDevice| Message::text(serde_json::to_string(&msg).unwrap());
        ws.send(send(FromDevice::Hello {
            protocol: PROTOCOL_VERSION,
            firmware: "test".into(),
            board: "fake".into(),
            config,
            login_required: false,
        }))
        .await
        .unwrap();

        while let Some(Ok(message)) = ws.next().await {
            // pings are answered by tungstenite; like the firmware, only text counts
            let Message::Text(text) = message else {
                continue;
            };
            let replies = match serde_json::from_str::<ToDevice>(text.as_str()).unwrap() {
                ToDevice::Send { id, .. } if !config.tx_enabled => {
                    vec![FromDevice::Result(ResultMsg::err(
                        id,
                        ErrorCode::TxDisabled,
                    ))]
                }
                ToDevice::Send {
                    id,
                    dst,
                    pb,
                    sb,
                    data,
                } => {
                    // answers with the data reversed, and reports the telegram
                    let mut response = data.0.clone();
                    response.reverse();
                    vec![
                        FromDevice::Telegram(TelegramMsg {
                            ts: 42,
                            src: config.address,
                            dst,
                            pb,
                            sb,
                            data,
                            response: Some(Hex(response.clone())),
                            unanswered: false,
                            rejected: false,
                        }),
                        FromDevice::Result(ResultMsg {
                            id,
                            ok: true,
                            response: Some(Hex(response)),
                            error: None,
                        }),
                    ]
                }
                ToDevice::GetConfig => vec![FromDevice::Config(config)],
                ToDevice::Login { password } if password == "secret12" => {
                    vec![FromDevice::Config(config)]
                }
                ToDevice::Login { .. } => vec![FromDevice::Error {
                    error: ErrorCode::Unauthorized,
                    message: "wrong password".into(),
                }],
                ToDevice::LoginChallenge if !challenges => vec![FromDevice::Error {
                    error: ErrorCode::Invalid,
                    message: "unknown message".into(),
                }],
                ToDevice::LoginChallenge => {
                    vec![FromDevice::Challenge(openebus_api::auth::Challenge {
                        scheme: openebus_api::auth::Scheme::Pbkdf2,
                        iterations: 1000,
                        salt: openebus_api::auth::hex(&[5; 16]),
                        nonce: openebus_api::auth::hex(&FAKE_NONCE),
                    })]
                }
                ToDevice::LoginProof { nonce, proof }
                    if nonce == openebus_api::auth::hex(&FAKE_NONCE)
                        && proof
                            == openebus_api::auth::hex(&openebus_api::auth::login_proof(
                                &fake_key(),
                                &FAKE_NONCE,
                            )) =>
                {
                    vec![FromDevice::Config(config)]
                }
                ToDevice::LoginProof { .. } => vec![FromDevice::Error {
                    error: ErrorCode::Unauthorized,
                    message: "wrong proof".into(),
                }],
                ToDevice::SetConfig(update) => match config.apply(&update) {
                    Ok(new) => {
                        config = new;
                        vec![FromDevice::Config(config)]
                    }
                    Err(error) => vec![FromDevice::Error {
                        error,
                        message: "invalid".into(),
                    }],
                },
            };
            for reply in replies {
                ws.send(send(reply)).await.unwrap();
            }
        }
    });
    format!("ws://{addr}/ws")
}

#[tokio::test]
async fn hello_config_and_send() {
    let client = Client::connect(&fake_device().await).await.unwrap();
    assert_eq!(client.info().board, "fake");
    assert!(!client.initial_config().tx_enabled);

    let request = Request::new(0x08, 0x07, 0x04, &[0x01, 0x02]).unwrap();
    assert!(matches!(
        client.send(request).await,
        Err(Error::Device(ErrorCode::TxDisabled))
    ));

    // invalid value is rejected by the device
    let bad = ConfigUpdate {
        address: Some(Byte(0x08)),
        ..Default::default()
    };
    assert!(matches!(
        client.set_config(bad).await,
        Err(Error::Device(ErrorCode::Invalid))
    ));

    let enable = ConfigUpdate {
        tx_enabled: Some(true),
        ..Default::default()
    };
    assert!(client.set_config(enable).await.unwrap().tx_enabled);
    assert!(client.config().await.unwrap().tx_enabled);

    let mut telegrams = client.telegrams();
    let response = client.send(request).await.unwrap();
    assert_eq!(response, Some(vec![0x02, 0x01]));

    let telegram = telegrams.recv().await.unwrap();
    assert_eq!(telegram.to_string(), "ff080704020102 / 020201");
}

#[tokio::test]
async fn login() {
    let client = Client::connect(&fake_device().await).await.unwrap();
    assert!(!client.info().login_required);
    assert!(matches!(
        client.login("wrong").await,
        Err(Error::Device(ErrorCode::Unauthorized))
    ));
    assert!(client.login("secret12").await.is_ok());
}

#[tokio::test]
async fn login_falls_back_to_the_plain_password_on_older_firmware() {
    let client = Client::connect(&fake_device_with(false).await)
        .await
        .unwrap();
    assert!(matches!(
        client.login("wrong").await,
        Err(Error::Device(ErrorCode::Unauthorized))
    ));
    assert!(client.login("secret12").await.is_ok());
}

#[tokio::test]
async fn events_include_config_changes() {
    let client = Client::connect(&fake_device().await).await.unwrap();
    let mut events = client.events();
    client
        .set_config(ConfigUpdate {
            lockout: Some(5),
            ..Default::default()
        })
        .await
        .unwrap();
    match events.recv().await.unwrap() {
        Event::Config(config) => assert_eq!(config.lockout, 5),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn connect_fails_without_device() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    drop(listener);
    assert!(Client::connect(&url).await.is_err());
}

#[tokio::test]
async fn client_as_adapter() {
    use openebus::Adapter;

    let client = Client::connect(&fake_device().await).await.unwrap();
    let mut adapter: Box<dyn Adapter> = Box::new(client);
    assert_eq!(adapter.describe(), "openebus fake (firmware test)");

    // sending is disabled on the fake device
    let request = Request::new(0x08, 0x07, 0x04, &[]).unwrap();
    assert!(matches!(
        adapter.send(request).await,
        Err(Error::Device(ErrorCode::TxDisabled))
    ));
    drop(adapter);
}

#[tokio::test]
async fn adapter_reports_telegrams_and_end() {
    use openebus::Adapter;

    // a device that reports one telegram and then closes the connection
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let send = |msg: FromDevice| Message::text(serde_json::to_string(&msg).unwrap());
        let config = Config {
            address: Byte(0xff),
            tx_enabled: false,
            lockout: 3,
            retries: 3,
        };
        for msg in [
            FromDevice::Hello {
                protocol: PROTOCOL_VERSION,
                firmware: "test".into(),
                board: "fake".into(),
                config,
                login_required: false,
            },
            FromDevice::Telegram(TelegramMsg {
                ts: 1,
                src: Byte(0x30),
                dst: Byte(0xfe),
                pb: Byte(0x07),
                sb: Byte(0x00),
                data: Hex(vec![0x01]),
                response: None,
                unanswered: false,
                rejected: false,
            }),
        ] {
            ws.send(send(msg)).await.unwrap();
        }
        ws.close(None).await.unwrap();
    });

    let before = std::time::SystemTime::now();
    let mut client = Client::connect(&url).await.unwrap();
    match client.next_event().await.unwrap() {
        Event::Telegram(t) => {
            assert_eq!(t.to_string(), "30fe07000101");
            assert!(t.time >= before);
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(client.next_event().await, Err(Error::Closed)));
}
