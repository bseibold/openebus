//! The web interface password, login sessions and the button login.
//!
//! Stored is a key derived from the password (`openebus_device::auth`), in
//! NVS; sessions and login nonces are in RAM (`openebus_device::session`).
//! The login protocol: `openebus_api::auth` and docs/websocket-api.md
//! ("Login and sessions").

use alloc::string::{String, ToString};
use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicBool, Ordering};

use critical_section::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_time::{Instant, Timer};
use esp_hal_wifimanager::Key;
use log::{info, warn};
use openebus_api::auth as proto;
use openebus_device::auth::{self, KeyError, PasswordError, Stored};
use openebus_device::session::{self, ButtonBusy, Id, Info, Sessions, Via};
use sha2::{Digest, Sha256};

use crate::config;

/// NVS key of the stored key.
const KEY: Key = Key::from_str("oe_web_pass");
/// NVS key of `allow_plain` (0 or 1; absent: allowed).
const KEY_ALLOW_PLAIN: Key = Key::from_str("oe_allow_plain");

static STORED: Mutex<RefCell<Option<Stored>>> = Mutex::new(RefCell::new(None));
static SESSIONS: Mutex<RefCell<Sessions>> = Mutex::new(RefCell::new(Sessions::new()));
static ALLOW_PLAIN: AtomicBool = AtomicBool::new(true);
/// SHA-256 of salt and the last plain password that matched: later requests
/// with it skip the key derivation.
static PLAIN_OK: Mutex<Cell<Option<[u8; 32]>>> = Mutex::new(Cell::new(None));
/// One plain password derivation at a time (each takes about a second).
static PLAIN_LOCK: embassy_sync::mutex::Mutex<CriticalSectionRawMutex, ()> =
    embassy_sync::mutex::Mutex::new(());

/// Delay after a wrong password or proof, against guessing.
const FAILURE_DELAY_MS: u64 = 1000;
/// PBKDF2 iterations between yields, so other tasks keep running.
const ITERATIONS_PER_STEP: u32 = 500;

fn now_ms() -> u64 {
    Instant::now().as_millis()
}

fn random16() -> [u8; 16] {
    let rng = esp_hal::rng::Rng::new();
    let mut bytes = [0u8; 16];
    for chunk in bytes.chunks_mut(4) {
        chunk.copy_from_slice(&rng.random().to_le_bytes());
    }
    bytes
}

fn sessions<R>(f: impl FnOnce(&mut Sessions) -> R) -> R {
    critical_section::with(|cs| f(&mut SESSIONS.borrow_ref_mut(cs)))
}

fn stored() -> Option<Stored> {
    critical_section::with(|cs| STORED.borrow_ref(cs).clone())
}

async fn derive<T>(mut step: impl FnMut(u32) -> Option<T>) -> T {
    loop {
        if let Some(done) = step(ITERATIONS_PER_STEP) {
            return done;
        }
        embassy_futures::yield_now().await;
    }
}

/// Loads the key and `allow_plain` from NVS; call once at boot, after
/// [`config::load`].
pub async fn load() {
    let Some(nvs) = config::nvs() else {
        return;
    };
    if let Ok(text) = nvs.get::<String>(&KEY).await {
        let stored = Stored::parse(&text).unwrap_or_else(|| {
            // fail closed: a key nobody knows (the console's
            // `password clear` still helps)
            warn!("the stored password is unreadable: use `password clear` on the console");
            Stored {
                scheme: proto::Scheme::Pbkdf2,
                iterations: proto::DEFAULT_ITERATIONS,
                salt: random16().to_vec(),
                key: Sha256::digest(random16()).into(),
            }
        });
        critical_section::with(|cs| STORED.borrow_ref_mut(cs).replace(stored));
    }
    if let Ok(v) = nvs.get::<u8>(&KEY_ALLOW_PLAIN).await {
        ALLOW_PLAIN.store(v != 0, Ordering::Relaxed);
    }
    info!(
        "web password {}, plain passwords {}",
        if password_set() { "set" } else { "not set" },
        if allow_plain() { "allowed" } else { "refused" }
    );
}

/// Whether a password is set.
pub fn password_set() -> bool {
    critical_section::with(|cs| STORED.borrow_ref(cs).is_some())
}

/// Whether plain passwords are accepted (HTTP Basic, plain login).
pub fn allow_plain() -> bool {
    ALLOW_PLAIN.load(Ordering::Relaxed)
}

/// Who sent a request: its session (cookie) and whether it had the right
/// password by HTTP Basic.
#[derive(Debug, Clone, Copy, Default)]
pub struct Caller {
    pub session: Option<(Id, Info)>,
    pub basic: bool,
}

impl Caller {
    /// The console: as if with the password.
    pub const CONSOLE: Caller = Caller {
        session: None,
        basic: true,
    };

    /// May change settings.
    pub fn authorized(&self) -> bool {
        !password_set() || self.basic || self.active_session().is_some()
    }

    /// The session, if active (not a pending button login).
    pub fn active_session(&self) -> Option<Id> {
        self.session.filter(|(_, s)| !s.pending).map(|(id, _)| id)
    }

    fn button_session(&self) -> bool {
        self.session
            .is_some_and(|(_, s)| s.via == Via::Button && !s.pending)
    }

    /// May set a new password without proving the current one.
    fn may_set_unprotected(&self) -> bool {
        !password_set() || self.basic || self.button_session()
    }
}

/// The caller of a request with these headers (checks a Basic password,
/// which can take a second the first time).
pub async fn caller(authorization: Option<&str>, cookie: Option<&str>) -> Caller {
    let now = now_ms();
    let session = cookie
        .and_then(session::from_cookie)
        .and_then(|id| sessions(|s| s.get(&id, now)).map(|info| (id, info)));
    let basic = match authorization.and_then(auth::basic_password) {
        Some(password) if password_set() => check_plain(&password).await,
        _ => false,
    };
    Caller { session, basic }
}

/// Whether a plain password is right (false while plain passwords are
/// refused); waits a second if wrong.
pub async fn check_plain(password: &str) -> bool {
    let Some(stored) = stored() else {
        return true;
    };
    if !allow_plain() {
        warn!("plain password refused (allow_plain is off)");
        Timer::after_millis(FAILURE_DELAY_MS).await;
        return false;
    }
    let fingerprint: [u8; 32] = Sha256::new()
        .chain_update(&stored.salt)
        .chain_update(password.as_bytes())
        .finalize()
        .into();
    let cached = || {
        critical_section::with(|cs| PLAIN_OK.borrow(cs).get())
            .is_some_and(|ok| proto::equal(&ok, &fingerprint))
    };
    if cached() {
        return true;
    }
    let _one_at_a_time = PLAIN_LOCK.lock().await;
    if cached() {
        return true;
    }
    let ok = match stored.scheme {
        // on the SHA accelerator (about 4 times faster than software)
        proto::Scheme::Pbkdf2 => {
            match crate::hwsha::pbkdf2(password.as_bytes(), &stored.salt, stored.iterations).await {
                Some(key) => proto::equal(&key, &stored.key),
                None => {
                    let mut check = stored.check_plain(password);
                    derive(|n| check.step(n)).await
                }
            }
        }
        proto::Scheme::Sha256i => {
            let mut check = stored.check_plain(password);
            derive(|n| check.step(n)).await
        }
    };
    if ok {
        critical_section::with(|cs| PLAIN_OK.borrow(cs).set(Some(fingerprint)));
    } else {
        warn!("wrong password");
        Timer::after_millis(FAILURE_DELAY_MS).await;
    }
    ok
}

/// A login challenge (`None` without a password).
pub fn challenge() -> Option<proto::Challenge> {
    let stored = stored()?;
    let nonce = random16();
    sessions(|s| s.add_nonce(nonce, now_ms()));
    Some(stored.challenge(&nonce))
}

/// Checks a challenge answer (hex), using up the nonce; waits a second if
/// wrong.
pub async fn check_proof(nonce: &str, proof: &str) -> bool {
    let Some(stored) = stored() else {
        return true;
    };
    let ok = proto::unhex(nonce)
        .filter(|nonce| sessions(|s| s.take_nonce(nonce, now_ms())))
        .is_some_and(|nonce| stored.verify_proof(&nonce, proof));
    if !ok {
        warn!("wrong login proof (or an unknown or expired nonce)");
        Timer::after_millis(FAILURE_DELAY_MS).await;
    }
    ok
}

/// A new session after a password login.
pub fn new_session() -> Id {
    let id = random16();
    sessions(|s| s.login(id, now_ms()));
    info!("login: new session");
    id
}

/// Why a button login cannot start.
pub enum ButtonError {
    /// Without a password there is nothing to log in to.
    NoPassword,
    /// The board has no button the firmware reads (the Shield v5 for now).
    NoButton,
    Busy(ButtonBusy),
}

/// Starts a button login: a pending session.
pub fn start_button() -> Result<Id, ButtonError> {
    if !password_set() {
        return Err(ButtonError::NoPassword);
    }
    if !crate::leds::has_button() {
        return Err(ButtonError::NoButton);
    }
    // one confirmation at a time: not while an upload or a new owner key
    // waits for the press
    if let Some(remaining_ms) = crate::leds::confirm_waiting_ms() {
        return Err(ButtonError::Busy(session::ButtonBusy { remaining_ms }));
    }
    let id = random16();
    sessions(|s| s.start_button(id, now_ms())).map_err(ButtonError::Busy)?;
    warn!(
        "button login requested: press the button within {} s to confirm it",
        session::PENDING_MS / 1000
    );
    Ok(id)
}

/// A short press of the button: confirms the pending button login.
pub fn press() {
    if sessions(|s| s.press(now_ms())) {
        warn!(
            "button login confirmed: valid for {} minutes",
            session::BUTTON_MS / 60_000
        );
    } else {
        info!("button pressed (no login waiting)");
    }
}

/// Milliseconds a button login still waits for the press.
pub fn button_pending_ms() -> Option<u64> {
    sessions(|s| s.button_pending(now_ms()))
}

/// Ends a session.
pub fn logout(id: &Id) {
    sessions(|s| s.logout(id));
    info!("logout");
}

/// Whether session `id` is still active (a WebSocket checks it for every
/// message).
pub fn session_active(id: &Id) -> bool {
    sessions(|s| s.is_active(id, now_ms()))
}

/// A password operation (`POST /api/password`, the console).
pub enum PasswordOp {
    /// Sealed with the current key: proves the current password.
    Change {
        nonce: String,
        iterations: u32,
        salt: String,
        key: String,
        mac: String,
    },
    /// A new key, unprotected.
    Key {
        iterations: u32,
        salt: String,
        key: String,
    },
    /// A new password in plain text (the adapter derives the key).
    Plain(String),
    /// Remove the password: with a login proof (nonce, proof), or without.
    Remove(Option<(String, String)>),
}

/// Why the password was not changed.
#[derive(Debug)]
pub enum SetError {
    /// Not allowed for this caller (`403`).
    Forbidden(&'static str),
    /// Invalid input (`400`).
    Invalid(String),
    /// NVS unavailable or write failed.
    Storage,
}

impl core::fmt::Display for SetError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Forbidden(why) => write!(f, "{why}"),
            Self::Invalid(why) => write!(f, "{why}"),
            Self::Storage => write!(f, "could not be saved"),
        }
    }
}

impl From<PasswordError> for SetError {
    fn from(e: PasswordError) -> Self {
        Self::Invalid(e.to_string())
    }
}

const NEED_CURRENT: &str =
    "changing the password needs the current one (or a button login): use `change`";

/// Sets, changes or removes the password; ends all other sessions.
pub async fn set_password(op: PasswordOp, caller: &Caller) -> Result<(), SetError> {
    let unprotected = caller.may_set_unprotected();
    let new = match op {
        PasswordOp::Change {
            nonce,
            iterations,
            salt,
            key,
            mac,
        } => {
            let stored = stored().ok_or(SetError::Forbidden("no password set: use `key`"))?;
            let nonce = proto::unhex(&nonce)
                .filter(|n| sessions(|s| s.take_nonce(n, now_ms())))
                .ok_or(SetError::Forbidden("unknown or expired nonce"))?;
            match stored.open_change(&nonce, iterations, &salt, &key, &mac) {
                Ok(new) => Some(new),
                Err(KeyError::Mac) => {
                    Timer::after_millis(FAILURE_DELAY_MS).await;
                    return Err(SetError::Forbidden("the current password is wrong"));
                }
                Err(e) => return Err(SetError::Invalid(e.to_string())),
            }
        }
        PasswordOp::Key {
            iterations,
            salt,
            key,
        } => {
            if !unprotected {
                return Err(SetError::Forbidden(NEED_CURRENT));
            }
            let new = Stored::from_client(iterations, &salt, &key)
                .map_err(|e| SetError::Invalid(e.to_string()))?;
            Some(new)
        }
        PasswordOp::Plain(password) => {
            if !unprotected {
                return Err(SetError::Forbidden(NEED_CURRENT));
            }
            if !allow_plain() && !caller.basic {
                return Err(SetError::Forbidden(
                    "plain passwords are refused (allow_plain)",
                ));
            }
            auth::validate(&password)?;
            let salt = random16();
            let iterations = proto::DEFAULT_ITERATIONS;
            let key = match crate::hwsha::pbkdf2(password.as_bytes(), &salt, iterations).await {
                Some(key) => key,
                None => {
                    let mut derivation = auth::derive_new(&password, salt, iterations);
                    derive(|n| derivation.step(n)).await.key
                }
            };
            Some(Stored {
                scheme: proto::Scheme::Pbkdf2,
                iterations,
                salt: salt.to_vec(),
                key,
            })
        }
        PasswordOp::Remove(Some((nonce, proof))) => {
            if !check_proof(&nonce, &proof).await {
                return Err(SetError::Forbidden("the current password is wrong"));
            }
            None
        }
        PasswordOp::Remove(None) => {
            if !unprotected {
                return Err(SetError::Forbidden(NEED_CURRENT));
            }
            None
        }
    };
    let nvs = config::nvs().ok_or(SetError::Storage)?;
    match &new {
        Some(stored) => nvs
            .set(&KEY, stored.to_text().as_str())
            .await
            .map_err(|e| {
                warn!("could not save the password: {e:?}");
                SetError::Storage
            })?,
        // deleting a missing key is fine
        None => {
            let _ = nvs.delete(&KEY).await;
        }
    }
    info!(
        "web password {}",
        if new.is_some() { "set" } else { "removed" }
    );
    critical_section::with(|cs| {
        *STORED.borrow_ref_mut(cs) = new;
        PLAIN_OK.borrow(cs).set(None);
    });
    let keep = caller.active_session();
    sessions(|s| s.end_all_except(keep.as_ref()));
    Ok(())
}

/// Switches plain passwords on or off (saved).
pub async fn set_allow_plain(allow: bool) -> Result<(), SetError> {
    let nvs = config::nvs().ok_or(SetError::Storage)?;
    nvs.set(&KEY_ALLOW_PLAIN, u8::from(allow))
        .await
        .map_err(|_| SetError::Storage)?;
    ALLOW_PLAIN.store(allow, Ordering::Relaxed);
    if !allow {
        critical_section::with(|cs| PLAIN_OK.borrow(cs).set(None));
    }
    info!(
        "plain passwords {}",
        if allow { "allowed" } else { "refused" }
    );
    Ok(())
}
