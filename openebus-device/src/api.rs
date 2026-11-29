//! Handling of WebSocket API messages from clients.

use alloc::string::ToString;

use ebus_protocol::Request;
use openebus_api::{
    Config, ConfigUpdate, ErrorCode, FromDevice, PROTOCOL_VERSION, ResultMsg, ToDevice,
};

/// A telegram to send for API connection `conn`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendRequest {
    pub conn: u32,
    pub id: u32,
    pub request: Request,
}

/// What the connection has to do with a client message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// Answer directly.
    Reply(FromDevice),
    /// Queue for the bus; if the queue is full, answer [`queue_full`].
    Send(SendRequest),
    /// Apply and persist; broadcast the new settings, or answer
    /// [`config_rejected`] if invalid.
    SetConfig(ConfigUpdate),
    /// Check the plain password; on success the connection may send and
    /// change settings (answer [`logged_in`]), else answer [`unauthorized`].
    Login(alloc::string::String),
    /// Answer a fresh challenge (`openebus_api::auth`).
    LoginChallenge,
    /// Check a challenge answer (nonce and proof, hex); answers as `Login`.
    LoginProof {
        nonce: alloc::string::String,
        proof: alloc::string::String,
    },
}

/// The greeting sent after connecting.
pub fn hello(firmware: &str, board: &str, config: Config, login_required: bool) -> FromDevice {
    FromDevice::Hello {
        protocol: PROTOCOL_VERSION,
        firmware: firmware.to_string(),
        board: board.to_string(),
        config,
        login_required,
    }
}

/// Decides what to do with a text message from connection `conn`;
/// `authorized`: the connection may send and change settings.
pub fn handle_message(text: &[u8], conn: u32, config: &Config, authorized: bool) -> Command {
    let msg = match serde_json::from_slice::<ToDevice>(text) {
        Ok(msg) => msg,
        Err(e) => return Command::Reply(invalid(e.to_string())),
    };
    match msg {
        ToDevice::Send { id, .. } if !authorized => Command::Reply(FromDevice::Result(
            ResultMsg::err(id, ErrorCode::Unauthorized),
        )),
        ToDevice::Send {
            id,
            dst,
            pb,
            sb,
            data,
        } => match ToDevice::request(dst, pb, sb, &data) {
            Ok(request) => Command::Send(SendRequest { conn, id, request }),
            Err(_) => Command::Reply(FromDevice::Result(ResultMsg::err(id, ErrorCode::Invalid))),
        },
        ToDevice::GetConfig => Command::Reply(FromDevice::Config(*config)),
        ToDevice::SetConfig(_) if !authorized => Command::Reply(unauthorized()),
        ToDevice::SetConfig(update) => Command::SetConfig(update),
        ToDevice::Login { password } => Command::Login(password),
        ToDevice::LoginChallenge => Command::LoginChallenge,
        ToDevice::LoginProof { nonce, proof } => Command::LoginProof { nonce, proof },
    }
}

/// Reply to a successful login: the current settings.
pub fn logged_in(config: &Config) -> FromDevice {
    FromDevice::Config(*config)
}

/// Reply to a failed login or a write without login.
pub fn unauthorized() -> FromDevice {
    FromDevice::Error {
        error: ErrorCode::Unauthorized,
        message: "login required (wrong or missing password)".to_string(),
    }
}

/// Reply for a non-text or otherwise unsupported frame.
pub fn unsupported_frame() -> FromDevice {
    invalid("only unfragmented text messages are supported".to_string())
}

/// Reply when the send queue is full.
pub fn queue_full(id: u32) -> FromDevice {
    FromDevice::Result(ResultMsg::err(id, ErrorCode::QueueFull))
}

/// Reply when settings were rejected.
pub fn config_rejected(error: ErrorCode) -> FromDevice {
    FromDevice::Error {
        error,
        message: "invalid settings".to_string(),
    }
}

fn invalid(message: alloc::string::String) -> FromDevice {
    FromDevice::Error {
        error: ErrorCode::Invalid,
        message,
    }
}

#[cfg(test)]
mod tests {
    use openebus_api::Byte;

    use super::*;
    use crate::config::DEFAULT;

    fn handle(text: &str) -> Command {
        handle_message(text.as_bytes(), 3, &DEFAULT, true)
    }

    #[test]
    fn writes_need_a_login() {
        let send = r#"{"type":"send","id":7,"dst":"08","pb":"07","sb":"04"}"#;
        assert_eq!(
            handle_message(send.as_bytes(), 3, &DEFAULT, false),
            Command::Reply(FromDevice::Result(ResultMsg::err(
                7,
                ErrorCode::Unauthorized
            )))
        );
        let set = r#"{"type":"set_config","tx_enabled":true}"#;
        assert_eq!(
            handle_message(set.as_bytes(), 3, &DEFAULT, false),
            Command::Reply(unauthorized())
        );
        // reading is open
        assert_eq!(
            handle_message(br#"{"type":"get_config"}"#, 3, &DEFAULT, false),
            Command::Reply(FromDevice::Config(DEFAULT))
        );
        assert_eq!(
            handle_message(
                br#"{"type":"login","password":"secret12"}"#,
                3,
                &DEFAULT,
                false
            ),
            Command::Login("secret12".to_string())
        );
    }

    #[test]
    fn send() {
        let cmd = handle(r#"{"type":"send","id":7,"dst":"08","pb":"07","sb":"04","data":"01"}"#);
        assert_eq!(
            cmd,
            Command::Send(SendRequest {
                conn: 3,
                id: 7,
                request: Request::new(0x08, 0x07, 0x04, &[0x01]).unwrap(),
            })
        );
    }

    #[test]
    fn send_invalid_request() {
        // SYN as destination, more than 16 data bytes
        for text in [
            r#"{"type":"send","id":1,"dst":"aa","pb":"07","sb":"04"}"#,
            r#"{"type":"send","id":1,"dst":"08","pb":"07","sb":"04","data":"0000000000000000000000000000000000"}"#,
        ] {
            assert_eq!(
                handle(text),
                Command::Reply(FromDevice::Result(ResultMsg::err(1, ErrorCode::Invalid))),
                "{text}"
            );
        }
    }

    #[test]
    fn malformed() {
        for text in ["", "{}", "not json", r#"{"type":"send","id":1}"#] {
            assert!(
                matches!(
                    handle(text),
                    Command::Reply(FromDevice::Error {
                        error: ErrorCode::Invalid,
                        ..
                    })
                ),
                "{text}"
            );
        }
    }

    #[test]
    fn config() {
        assert_eq!(
            handle(r#"{"type":"get_config"}"#),
            Command::Reply(FromDevice::Config(DEFAULT))
        );
        assert_eq!(
            handle(r#"{"type":"set_config","address":"31"}"#),
            Command::SetConfig(ConfigUpdate {
                address: Some(Byte(0x31)),
                ..Default::default()
            })
        );
    }

    #[test]
    fn greeting() {
        let FromDevice::Hello {
            protocol, board, ..
        } = hello("1.0", "board", DEFAULT, false)
        else {
            panic!()
        };
        assert_eq!((protocol, board.as_str()), (PROTOCOL_VERSION, "board"));
    }
}
