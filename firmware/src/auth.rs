//! The web interface password, login sessions and the button login: the
//! state and logic are `openebus_device::auth::Login`; here the instance and
//! the functions the rest of the firmware calls.
//! The login protocol: `openebus_api::auth` and docs/websocket-api.md
//! ("Login and sessions").

use openebus_device::auth::Login;
pub use openebus_device::auth::{ButtonError, Caller, SetError};
pub use openebus_device::server::PasswordOp;
use openebus_device::session::Id;

use crate::hal::Esp;

static LOGIN: Login = Login::new();

/// The login state, for the device (`openebus_device::device`).
pub fn login() -> &'static Login {
    &LOGIN
}

/// Loads the key and `allow_plain` from NVS; call once at boot, after
/// [`crate::config::load`].
pub async fn load() {
    LOGIN.load(&Esp).await;
}

/// Whether a password is set.
pub fn password_set() -> bool {
    LOGIN.password_set()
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

/// Sets, changes or removes the password; ends all other sessions.
pub async fn set_password(op: PasswordOp, caller: &Caller) -> Result<(), SetError> {
    LOGIN.set_password(&Esp, op, caller).await
}
