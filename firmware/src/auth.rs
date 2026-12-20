//! The web interface password, login sessions and the button login: the
//! state and logic are `openebus_device::auth::Login`; here the instance and
//! the functions the rest of the firmware calls.
//! The login protocol: `openebus_api::auth` and docs/websocket-api.md
//! ("Login and sessions").

use openebus_api::auth as proto;
use openebus_device::auth::Login;
pub use openebus_device::auth::{ButtonError, Caller, SetError};
pub use openebus_device::server::PasswordOp;
use openebus_device::session::Id;

use crate::hal::Esp;

static LOGIN: Login = Login::new();

/// Loads the key and `allow_plain` from NVS; call once at boot, after
/// [`crate::config::load`].
pub async fn load() {
    LOGIN.load(&Esp).await;
}

/// Whether a password is set.
pub fn password_set() -> bool {
    LOGIN.password_set()
}

/// Whether plain passwords are accepted (HTTP Basic, plain login).
pub fn allow_plain() -> bool {
    LOGIN.allow_plain()
}

/// The caller of a request with these headers (checks a Basic password,
/// which can take a second the first time).
pub async fn caller(authorization: Option<&str>, cookie: Option<&str>) -> Caller {
    LOGIN.caller(&Esp, authorization, cookie).await
}

/// Whether a plain password is right (false while plain passwords are
/// refused); waits a second if wrong.
pub async fn check_plain(password: &str) -> bool {
    LOGIN.check_plain(&Esp, password).await
}

/// A login challenge (`None` without a password).
pub fn challenge() -> Option<proto::Challenge> {
    LOGIN.challenge(&Esp)
}

/// Checks a challenge answer (hex), using up the nonce; waits a second if
/// wrong.
pub async fn check_proof(nonce: &str, proof: &str) -> bool {
    LOGIN.check_proof(&Esp, nonce, proof).await
}

/// A new session after a password login.
pub fn new_session() -> Id {
    LOGIN.new_session(&Esp)
}

/// Starts a button login: a pending session.
pub fn start_button() -> Result<Id, ButtonError> {
    LOGIN.start_button(&Esp)
}

/// A short press of the button: confirms the pending button login.
pub fn press() {
    LOGIN.press(&Esp);
}

/// Milliseconds a button login still waits for the press.
pub fn button_pending_ms() -> Option<u64> {
    LOGIN.button_pending_ms(&Esp)
}

/// Ends a session.
pub fn logout(id: &Id) {
    LOGIN.logout(id);
}

/// Whether session `id` is still active (a WebSocket checks it for every
/// message).
pub fn session_active(id: &Id) -> bool {
    LOGIN.session_active(&Esp, id)
}

/// Sets, changes or removes the password; ends all other sessions.
pub async fn set_password(op: PasswordOp, caller: &Caller) -> Result<(), SetError> {
    LOGIN.set_password(&Esp, op, caller).await
}

/// Switches plain passwords on or off (saved).
pub async fn set_allow_plain(allow: bool) -> Result<(), SetError> {
    LOGIN.set_allow_plain(&Esp, allow).await
}
