//! Password protection of the web interface and the API's write operations:
//! the stored key and its checks. The login protocol (challenge, proof,
//! password change) is defined in `openebus_api::auth`; sessions are in
//! [`crate::session`].
//!
//! Stored is a key derived from the password, never the password, as the
//! text `<scheme>$<iterations>$<salt hex>$<key hex>`: `pbkdf2$10000$…` for
//! passwords set by this firmware, `sha256i$1000$…` for passwords set by the
//! first versions (they keep working until changed).

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::sync::atomic::{AtomicBool, Ordering};

use base64::Engine;
use critical_section::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use log::{info, warn};
use openebus_api::auth::{self as proto, Pbkdf2, SALT_LEN, Scheme};
use sha2::{Digest, Sha256};

use crate::hal::{Button, Clock, Crypto, Key, Random, Storage};
use crate::server::{self, PasswordOp};
use crate::session::{self, ButtonBusy, Id, Info, Sessions, Via};

/// Length limits of a password (checked where the password is seen: the web
/// interface, the console, a plain password over HTTP).
pub const MIN_LEN: usize = 8;
pub const MAX_LEN: usize = 64;

/// Why a password is not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordError {
    TooShort,
    TooLong,
    /// Control characters are not allowed (they cannot be typed reliably).
    InvalidCharacter,
}

impl core::fmt::Display for PasswordError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TooShort => write!(f, "password too short (at least {MIN_LEN} characters)"),
            Self::TooLong => write!(f, "password too long (at most {MAX_LEN} characters)"),
            Self::InvalidCharacter => write!(f, "password contains control characters"),
        }
    }
}

/// Checks the rules for a new password.
pub fn validate(password: &str) -> Result<(), PasswordError> {
    let len = password.chars().count();
    if len < MIN_LEN {
        return Err(PasswordError::TooShort);
    }
    if len > MAX_LEN {
        return Err(PasswordError::TooLong);
    }
    if password.chars().any(char::is_control) {
        return Err(PasswordError::InvalidCharacter);
    }
    Ok(())
}

/// The stored key of the password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stored {
    pub scheme: Scheme,
    pub iterations: u32,
    pub salt: Vec<u8>,
    pub key: [u8; 32],
}

/// Why a new key is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    /// Iterations outside `MIN_ITERATIONS..=MAX_ITERATIONS`.
    Iterations,
    /// Salt not `SALT_LEN` bytes, or not hex.
    Salt,
    /// Key not 32 bytes of hex.
    Key,
    /// A password change whose MAC does not verify with the current key
    /// (wrong current password, or a stale nonce).
    Mac,
}

impl core::fmt::Display for KeyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Iterations => write!(
                f,
                "iterations must be {}..{}",
                proto::MIN_ITERATIONS,
                proto::MAX_ITERATIONS
            ),
            Self::Salt => write!(f, "salt must be {SALT_LEN} bytes of hex"),
            Self::Key => write!(f, "key must be 32 bytes of hex"),
            Self::Mac => write!(f, "the current password is wrong"),
        }
    }
}

impl Stored {
    /// Parses the stored text; `None` if unreadable (matches nothing).
    pub fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('$');
        let (Some(scheme), Some(iterations), Some(salt), Some(key), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return None;
        };
        let scheme = Scheme::from_name(scheme)?;
        let iterations: u32 = iterations.parse().ok()?;
        if !(1..=proto::MAX_ITERATIONS).contains(&iterations) {
            return None;
        }
        Some(Self {
            scheme,
            iterations,
            salt: proto::unhex(salt)?,
            key: proto::unhex_array(key)?,
        })
    }

    /// The text to store.
    pub fn to_text(&self) -> String {
        alloc::format!(
            "{}${}${}${}",
            self.scheme.name(),
            self.iterations,
            proto::hex(&self.salt),
            proto::hex(&self.key)
        )
    }

    /// A new PBKDF2 key as a client sends it (hex fields).
    pub fn from_client(iterations: u32, salt: &str, key: &str) -> Result<Self, KeyError> {
        if !(proto::MIN_ITERATIONS..=proto::MAX_ITERATIONS).contains(&iterations) {
            return Err(KeyError::Iterations);
        }
        let salt = proto::unhex(salt)
            .filter(|s| s.len() == SALT_LEN)
            .ok_or(KeyError::Salt)?;
        let key = proto::unhex_array(key).ok_or(KeyError::Key)?;
        Ok(Self {
            scheme: Scheme::Pbkdf2,
            iterations,
            salt,
            key,
        })
    }

    /// The challenge for a login against this key.
    pub fn challenge(&self, nonce: &[u8]) -> proto::Challenge {
        proto::Challenge {
            scheme: self.scheme,
            iterations: self.iterations,
            salt: proto::hex(&self.salt),
            nonce: proto::hex(nonce),
        }
    }

    /// Whether `proof` (hex) answers `nonce` (constant time).
    pub fn verify_proof(&self, nonce: &[u8], proof: &str) -> bool {
        proto::unhex(proof)
            .is_some_and(|proof| proto::equal(&proof, &proto::login_proof(&self.key, nonce)))
    }

    /// A password change sealed with this key (`openebus_api::auth`): the new
    /// key, if the MAC verifies.
    pub fn open_change(
        &self,
        nonce: &[u8],
        iterations: u32,
        salt: &str,
        sealed: &str,
        mac: &str,
    ) -> Result<Self, KeyError> {
        let sealed: [u8; 32] = proto::unhex_array(sealed).ok_or(KeyError::Key)?;
        let salt_bytes = proto::unhex(salt).ok_or(KeyError::Salt)?;
        let expected = proto::change_mac(&self.key, nonce, iterations, &salt_bytes, &sealed);
        if !proto::unhex(mac).is_some_and(|mac| proto::equal(&mac, &expected)) {
            return Err(KeyError::Mac);
        }
        let key = proto::seal_key(&self.key, nonce, &sealed);
        Self::from_client(iterations, salt, &proto::hex(&key))
    }

    /// Starts checking a plain password (HTTP Basic, console) against this
    /// key: in steps, the key derivation takes long on a device.
    pub fn check_plain(&self, password: &str) -> PlainCheck {
        let work = match self.scheme {
            Scheme::Pbkdf2 => Work::Pbkdf2(alloc::boxed::Box::new(Pbkdf2::new(
                password.as_bytes(),
                &self.salt,
                self.iterations,
            ))),
            // fast enough (the first versions' 1000 rounds)
            Scheme::Sha256i => Work::Done(proto::sha256i(&self.salt, password, self.iterations)),
        };
        PlainCheck {
            expected: self.key,
            work,
        }
    }
}

/// A new PBKDF2 key for `password` (salt from the caller's RNG), computed in
/// steps: [`PlainCheck::step`] gives the key.
pub fn derive_new(password: &str, salt: [u8; SALT_LEN], iterations: u32) -> NewKey {
    NewKey {
        salt,
        iterations,
        work: Pbkdf2::new(password.as_bytes(), &salt, iterations),
    }
}

/// A key derivation in progress for a new password.
pub struct NewKey {
    salt: [u8; SALT_LEN],
    iterations: u32,
    work: Pbkdf2,
}

impl NewKey {
    /// Runs up to `n` iterations; the stored key once done.
    pub fn step(&mut self, n: u32) -> Option<Stored> {
        self.work.step(n).map(|key| Stored {
            scheme: Scheme::Pbkdf2,
            iterations: self.iterations,
            salt: self.salt.to_vec(),
            key,
        })
    }
}

enum Work {
    Pbkdf2(alloc::boxed::Box<Pbkdf2>),
    Done([u8; 32]),
}

/// A plain password check in progress.
pub struct PlainCheck {
    expected: [u8; 32],
    work: Work,
}

impl PlainCheck {
    /// Runs up to `n` iterations; whether the password matches once done.
    pub fn step(&mut self, n: u32) -> Option<bool> {
        let key = match &mut self.work {
            Work::Pbkdf2(p) => p.step(n)?,
            Work::Done(key) => *key,
        };
        Some(proto::equal(&key, &self.expected))
    }
}

/// The password of an `Authorization: Basic` header value (the user name is
/// ignored).
pub fn basic_password(header: &str) -> Option<String> {
    let encoded = header
        .trim()
        .strip_prefix("Basic ")
        .or_else(|| header.trim().strip_prefix("basic "))?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()?;
    let text = String::from_utf8(decoded).ok()?;
    let (_, password) = text.split_once(':')?;
    Some(String::from(password))
}

/// Delay after a wrong password or proof, against guessing.
const FAILURE_DELAY_MS: u64 = 1000;
/// PBKDF2 iterations between yields, so other tasks keep running.
const ITERATIONS_PER_STEP: u32 = 500;

const NEED_CURRENT: &str =
    "changing the password needs the current one (or a button login): use `change`";

/// Why a password operation failed.
pub use crate::server::PasswordError as SetError;

async fn derive<T>(mut step: impl FnMut(u32) -> Option<T>) -> T {
    loop {
        if let Some(done) = step(ITERATIONS_PER_STEP) {
            return done;
        }
        embassy_futures::yield_now().await;
    }
}

/// Who sent a request: its session (cookie) and whether it had the right
/// password by HTTP Basic.
#[derive(Debug, Clone, Copy)]
pub struct Caller {
    pub session: Option<(Id, Info)>,
    pub basic: bool,
    /// A password was set when the request arrived.
    pub password_set: bool,
}

impl Caller {
    /// The console: as if with the password.
    pub const CONSOLE: Caller = Caller {
        session: None,
        basic: true,
        password_set: true,
    };

    /// May change settings.
    pub fn authorized(&self) -> bool {
        !self.password_set || self.basic || self.active_session().is_some()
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
        !self.password_set || self.basic || self.button_session()
    }
}

impl server::Caller for Caller {
    fn authorized(&self) -> bool {
        Caller::authorized(self)
    }

    fn session(&self) -> Option<(Id, Info)> {
        self.session
    }

    fn basic(&self) -> bool {
        self.basic
    }
}

/// Why a button login cannot start.
#[derive(Debug)]
pub enum ButtonError {
    /// Without a password there is nothing to log in to.
    NoPassword,
    /// The board has no button.
    NoButton,
    Busy(ButtonBusy),
}

/// The web interface password, login sessions and the button login.
///
/// Stored is a key derived from the password ([`Stored`]), in the storage
/// ([`Key::WebPassword`]); sessions and login nonces are in RAM
/// ([`crate::session`]). The login protocol: `openebus_api::auth` and
/// docs/websocket-api.md ("Login and sessions").
pub struct Login {
    stored: Mutex<RefCell<Option<Stored>>>,
    sessions: Mutex<RefCell<Sessions>>,
    allow_plain: AtomicBool,
    /// SHA-256 of salt and the last plain password that matched: later
    /// requests with it skip the key derivation.
    plain_ok: Mutex<Cell<Option<[u8; 32]>>>,
    /// One plain password derivation at a time (each takes about a second).
    plain_lock: embassy_sync::mutex::Mutex<CriticalSectionRawMutex, ()>,
}

impl Login {
    pub const fn new() -> Self {
        Self {
            stored: Mutex::new(RefCell::new(None)),
            sessions: Mutex::new(RefCell::new(Sessions::new())),
            allow_plain: AtomicBool::new(true),
            plain_ok: Mutex::new(Cell::new(None)),
            plain_lock: embassy_sync::mutex::Mutex::new(()),
        }
    }

    fn sessions<R>(&self, f: impl FnOnce(&mut Sessions) -> R) -> R {
        critical_section::with(|cs| f(&mut self.sessions.borrow_ref_mut(cs)))
    }

    fn stored(&self) -> Option<Stored> {
        critical_section::with(|cs| self.stored.borrow_ref(cs).clone())
    }

    /// Loads the key and `allow_plain` from the storage; call once at boot.
    /// `allow_plain` is stored as 0 or 1 (absent: allowed).
    pub async fn load(&self, hal: &(impl Storage + Random)) {
        if let Some(text) = hal.get_str(Key::WebPassword).await {
            let stored = Stored::parse(&text).unwrap_or_else(|| {
                // fail closed: a key nobody knows (the console's
                // `password clear` still helps)
                warn!("the stored password is unreadable: use `password clear` on the console");
                Stored {
                    scheme: Scheme::Pbkdf2,
                    iterations: proto::DEFAULT_ITERATIONS,
                    salt: hal.random16().to_vec(),
                    key: Sha256::digest(hal.random16()).into(),
                }
            });
            critical_section::with(|cs| self.stored.borrow_ref_mut(cs).replace(stored));
        }
        if let Some(v) = hal.get_u8(Key::AllowPlain).await {
            self.allow_plain.store(v != 0, Ordering::Relaxed);
        }
        info!(
            "web password {}, plain passwords {}",
            if self.password_set() {
                "set"
            } else {
                "not set"
            },
            if self.allow_plain() {
                "allowed"
            } else {
                "refused"
            }
        );
    }

    /// Whether a password is set.
    pub fn password_set(&self) -> bool {
        critical_section::with(|cs| self.stored.borrow_ref(cs).is_some())
    }

    /// Whether plain passwords are accepted (HTTP Basic, plain login).
    pub fn allow_plain(&self) -> bool {
        self.allow_plain.load(Ordering::Relaxed)
    }

    /// The caller of a request with these headers (checks a Basic password,
    /// which can take a second the first time).
    pub async fn caller(
        &self,
        hal: &(impl Clock + Crypto),
        authorization: Option<&str>,
        cookie: Option<&str>,
    ) -> Caller {
        let now = hal.now_ms();
        let session = cookie
            .and_then(session::from_cookie)
            .and_then(|id| self.sessions(|s| s.get(&id, now)).map(|info| (id, info)));
        let password_set = self.password_set();
        let basic = match authorization.and_then(basic_password) {
            Some(password) if password_set => self.check_plain(hal, &password).await,
            _ => false,
        };
        Caller {
            session,
            basic,
            password_set,
        }
    }

    /// Whether a plain password is right (false while plain passwords are
    /// refused); waits a second if wrong.
    pub async fn check_plain(&self, hal: &(impl Clock + Crypto), password: &str) -> bool {
        let Some(stored) = self.stored() else {
            return true;
        };
        if !self.allow_plain() {
            warn!("plain password refused (allow_plain is off)");
            hal.sleep_ms(FAILURE_DELAY_MS).await;
            return false;
        }
        let fingerprint: [u8; 32] = Sha256::new()
            .chain_update(&stored.salt)
            .chain_update(password.as_bytes())
            .finalize()
            .into();
        let cached = || {
            critical_section::with(|cs| self.plain_ok.borrow(cs).get())
                .is_some_and(|ok| proto::equal(&ok, &fingerprint))
        };
        if cached() {
            return true;
        }
        let _one_at_a_time = self.plain_lock.lock().await;
        if cached() {
            return true;
        }
        let ok = match stored.scheme {
            // with the hardware accelerator, if there is one (on the ESP32
            // about 4 times faster than software)
            Scheme::Pbkdf2 => {
                match hal
                    .pbkdf2(password.as_bytes(), &stored.salt, stored.iterations)
                    .await
                {
                    Some(key) => proto::equal(&key, &stored.key),
                    None => {
                        let mut check = stored.check_plain(password);
                        derive(|n| check.step(n)).await
                    }
                }
            }
            Scheme::Sha256i => {
                let mut check = stored.check_plain(password);
                derive(|n| check.step(n)).await
            }
        };
        if ok {
            critical_section::with(|cs| self.plain_ok.borrow(cs).set(Some(fingerprint)));
        } else {
            warn!("wrong password");
            hal.sleep_ms(FAILURE_DELAY_MS).await;
        }
        ok
    }

    /// A login challenge (`None` without a password).
    pub fn challenge(&self, hal: &(impl Clock + Random)) -> Option<proto::Challenge> {
        let stored = self.stored()?;
        let nonce = hal.random16();
        self.sessions(|s| s.add_nonce(nonce, hal.now_ms()));
        Some(stored.challenge(&nonce))
    }

    /// Checks a challenge answer (hex), using up the nonce; waits a second
    /// if wrong.
    pub async fn check_proof(&self, hal: &impl Clock, nonce: &str, proof: &str) -> bool {
        let Some(stored) = self.stored() else {
            return true;
        };
        let ok = proto::unhex(nonce)
            .filter(|nonce| self.sessions(|s| s.take_nonce(nonce, hal.now_ms())))
            .is_some_and(|nonce| stored.verify_proof(&nonce, proof));
        if !ok {
            warn!("wrong login proof (or an unknown or expired nonce)");
            hal.sleep_ms(FAILURE_DELAY_MS).await;
        }
        ok
    }

    /// A new session after a password login.
    pub fn new_session(&self, hal: &(impl Clock + Random)) -> Id {
        let id = hal.random16();
        self.sessions(|s| s.login(id, hal.now_ms()));
        info!("login: new session");
        id
    }

    /// Starts a button login: a pending session.
    pub fn start_button(&self, hal: &(impl Clock + Random + Button)) -> Result<Id, ButtonError> {
        if !self.password_set() {
            return Err(ButtonError::NoPassword);
        }
        if !hal.has_button() {
            return Err(ButtonError::NoButton);
        }
        // one confirmation at a time: not while an upload or a new owner key
        // waits for the press
        if let Some(remaining_ms) = hal.confirm_waiting_ms() {
            return Err(ButtonError::Busy(ButtonBusy { remaining_ms }));
        }
        let id = hal.random16();
        self.sessions(|s| s.start_button(id, hal.now_ms()))
            .map_err(ButtonError::Busy)?;
        warn!(
            "button login requested: press the button within {} s to confirm it",
            session::PENDING_MS / 1000
        );
        Ok(id)
    }

    /// A short press of the button: confirms the pending button login.
    pub fn press(&self, hal: &impl Clock) {
        if self.sessions(|s| s.press(hal.now_ms())) {
            warn!(
                "button login confirmed: valid for {} minutes",
                session::BUTTON_MS / 60_000
            );
        } else {
            info!("button pressed (no login waiting)");
        }
    }

    /// Milliseconds a button login still waits for the press.
    pub fn button_pending_ms(&self, hal: &impl Clock) -> Option<u64> {
        self.sessions(|s| s.button_pending(hal.now_ms()))
    }

    /// Ends a session.
    pub fn logout(&self, id: &Id) {
        self.sessions(|s| s.logout(id));
        info!("logout");
    }

    /// Whether session `id` is still active (a WebSocket checks it for every
    /// message).
    pub fn session_active(&self, hal: &impl Clock, id: &Id) -> bool {
        self.sessions(|s| s.is_active(id, hal.now_ms()))
    }

    /// Sets, changes or removes the password; ends all other sessions.
    pub async fn set_password(
        &self,
        hal: &(impl Storage + Clock + Random + Crypto),
        op: PasswordOp,
        caller: &Caller,
    ) -> Result<(), SetError> {
        let unprotected = caller.may_set_unprotected();
        let new = match op {
            PasswordOp::Change {
                nonce,
                iterations,
                salt,
                key,
                mac,
            } => {
                let stored = self
                    .stored()
                    .ok_or(SetError::Forbidden("no password set: use `key`"))?;
                let nonce = proto::unhex(&nonce)
                    .filter(|n| self.sessions(|s| s.take_nonce(n, hal.now_ms())))
                    .ok_or(SetError::Forbidden("unknown or expired nonce"))?;
                match stored.open_change(&nonce, iterations, &salt, &key, &mac) {
                    Ok(new) => Some(new),
                    Err(KeyError::Mac) => {
                        hal.sleep_ms(FAILURE_DELAY_MS).await;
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
                if !self.allow_plain() && !caller.basic {
                    return Err(SetError::Forbidden(
                        "plain passwords are refused (allow_plain)",
                    ));
                }
                validate(&password)?;
                let salt = hal.random16();
                let iterations = proto::DEFAULT_ITERATIONS;
                let key = match hal.pbkdf2(password.as_bytes(), &salt, iterations).await {
                    Some(key) => key,
                    None => {
                        let mut derivation = derive_new(&password, salt, iterations);
                        derive(|n| derivation.step(n)).await.key
                    }
                };
                Some(Stored {
                    scheme: Scheme::Pbkdf2,
                    iterations,
                    salt: salt.to_vec(),
                    key,
                })
            }
            PasswordOp::Remove(Some((nonce, proof))) => {
                if !self.check_proof(hal, &nonce, &proof).await {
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
        match &new {
            Some(stored) => hal
                .set_str(Key::WebPassword, stored.to_text().as_str())
                .await
                .map_err(|_| {
                    warn!("could not save the password");
                    SetError::Storage
                })?,
            // deleting a missing key is fine
            None => {
                let _ = hal.delete(Key::WebPassword).await;
            }
        }
        info!(
            "web password {}",
            if new.is_some() { "set" } else { "removed" }
        );
        critical_section::with(|cs| {
            *self.stored.borrow_ref_mut(cs) = new;
            self.plain_ok.borrow(cs).set(None);
        });
        let keep = caller.active_session();
        self.sessions(|s| s.end_all_except(keep.as_ref()));
        Ok(())
    }

    /// Switches plain passwords on or off (saved).
    pub async fn set_allow_plain(&self, hal: &impl Storage, allow: bool) -> Result<(), SetError> {
        hal.set_u8(Key::AllowPlain, u8::from(allow))
            .await
            .map_err(|_| SetError::Storage)?;
        self.allow_plain.store(allow, Ordering::Relaxed);
        if !allow {
            critical_section::with(|cs| self.plain_ok.borrow(cs).set(None));
        }
        info!(
            "plain passwords {}",
            if allow { "allowed" } else { "refused" }
        );
        Ok(())
    }
}

impl Default for Login {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(mut c: PlainCheck) -> bool {
        loop {
            if let Some(ok) = c.step(1000) {
                return ok;
            }
        }
    }

    fn new_key(password: &str) -> Stored {
        let mut k = derive_new(password, [3; SALT_LEN], 10_000);
        loop {
            if let Some(stored) = k.step(999) {
                return stored;
            }
        }
    }

    #[test]
    fn legacy_hash_still_works() {
        // stored by the first firmware for "correct horse" with salt 7×16
        // (value computed independently from the old formula)
        let text = "sha256i$1000$07070707070707070707070707070707$928a78ecb17efe3a5d603f9ab2f22f1199fe9ad7b8ab23239f4155359f23763b";
        let stored = Stored::parse(text).unwrap();
        assert_eq!(stored.to_text(), text);
        assert!(run(stored.check_plain("correct horse")));
        assert!(!run(stored.check_plain("correct horsE")));
        // a challenge for it: the client derives the same legacy key
        let nonce = [1; 16];
        let c = stored.challenge(&nonce);
        assert_eq!(c.scheme, Scheme::Sha256i);
        let key = proto::derive(
            c.scheme,
            "correct horse",
            &proto::unhex(&c.salt).unwrap(),
            c.iterations,
        );
        assert!(stored.verify_proof(&nonce, &proto::hex(&proto::login_proof(&key, &nonce))));
    }

    #[test]
    fn new_keys_and_proofs() {
        let stored = new_key("a good password");
        assert_eq!(stored.scheme, Scheme::Pbkdf2);
        assert_eq!(Stored::parse(&stored.to_text()), Some(stored.clone()));
        assert!(run(stored.check_plain("a good password")));
        assert!(!run(stored.check_plain("a bad password")));
        let nonce = [5; 16];
        let key = proto::derive(Scheme::Pbkdf2, "a good password", &stored.salt, 10_000);
        let proof = proto::hex(&proto::login_proof(&key, &nonce));
        assert!(stored.verify_proof(&nonce, &proof));
        assert!(!stored.verify_proof(&[6; 16], &proof));
        assert!(!stored.verify_proof(&nonce, "00"));
        assert!(!stored.verify_proof(&nonce, "not hex"));
    }

    #[test]
    fn password_change() {
        let stored = new_key("old password");
        let old = stored.key;
        let new = proto::derive(Scheme::Pbkdf2, "new password", &[4; 16], 20_000);
        let nonce = [8; 16];
        let sealed = proto::seal_key(&old, &nonce, &new);
        let mac = proto::change_mac(&old, &nonce, 20_000, &[4; 16], &sealed);
        let (salt, sealed, mac) = (proto::hex(&[4; 16]), proto::hex(&sealed), proto::hex(&mac));
        let changed = stored
            .open_change(&nonce, 20_000, &salt, &sealed, &mac)
            .unwrap();
        assert_eq!(changed.key, new);
        assert_eq!(changed.iterations, 20_000);
        // tampered: other iterations, other nonce
        assert_eq!(
            stored.open_change(&nonce, 30_000, &salt, &sealed, &mac),
            Err(KeyError::Mac)
        );
        assert_eq!(
            stored.open_change(&[9; 16], 20_000, &salt, &sealed, &mac),
            Err(KeyError::Mac)
        );
    }

    #[test]
    fn client_keys_are_checked() {
        let key = proto::hex(&[1; 32]);
        let salt = proto::hex(&[2; 16]);
        assert!(Stored::from_client(100_000, &salt, &key).is_ok());
        assert_eq!(
            Stored::from_client(10, &salt, &key),
            Err(KeyError::Iterations)
        );
        assert_eq!(
            Stored::from_client(100_000, "0102", &key),
            Err(KeyError::Salt)
        );
        assert_eq!(
            Stored::from_client(100_000, &salt, "0102"),
            Err(KeyError::Key)
        );
    }

    #[test]
    fn unreadable_stored_text() {
        for text in [
            "",
            "plain",
            "sha256i$1000$zz$00",
            "sha256i$0$00$00",
            "md5$1$00$00",
        ] {
            assert_eq!(Stored::parse(text), None, "{text}");
        }
    }

    #[test]
    fn rules() {
        assert_eq!(validate("short"), Err(PasswordError::TooShort));
        assert_eq!(validate("long enough"), Ok(()));
        assert_eq!(
            validate("tab\tinside"),
            Err(PasswordError::InvalidCharacter)
        );
        assert_eq!(validate(&"x".repeat(65)), Err(PasswordError::TooLong));
        // characters, not bytes
        assert_eq!(validate("ääääääää"), Ok(()));
    }

    #[test]
    fn basic_header() {
        // "admin:secret pass"
        assert_eq!(
            basic_password("Basic YWRtaW46c2VjcmV0IHBhc3M=").as_deref(),
            Some("secret pass")
        );
        // empty user name, password with a colon: ":a:b"
        assert_eq!(basic_password("Basic OmE6Yg==").as_deref(), Some("a:b"));
        assert_eq!(basic_password("Bearer xyz"), None);
        assert_eq!(basic_password("Basic !!!"), None);
    }
}

#[cfg(test)]
mod login_tests {
    use embassy_futures::block_on;

    use super::*;
    use crate::hal::mem::Mem;

    const PASSWORD: &str = "correct horse";

    fn caller(login: &Login, hal: &Mem, session: Option<Id>, basic: bool) -> Caller {
        let cookie = session.map(|id| session::set_cookie(Some(&id)));
        let mut caller = block_on(login.caller(hal, None, cookie.as_deref()));
        caller.basic = basic;
        caller
    }

    /// A login with a password set (by the console).
    fn with_password() -> (Login, Mem) {
        let (login, hal) = (Login::new(), Mem::new());
        block_on(login.set_password(&hal, PasswordOp::Plain(PASSWORD.into()), &Caller::CONSOLE))
            .unwrap();
        (login, hal)
    }

    /// The proof a client computes for a challenge.
    fn answer(c: &proto::Challenge, password: &str) -> String {
        let salt = proto::unhex(&c.salt).unwrap();
        let key = proto::derive(c.scheme, password, &salt, c.iterations);
        proto::hex(&proto::login_proof(&key, &proto::unhex(&c.nonce).unwrap()))
    }

    #[test]
    fn without_a_password_everything_is_open() {
        let (login, hal) = (Login::new(), Mem::new());
        assert!(!login.password_set());
        assert!(login.allow_plain());
        assert!(block_on(login.check_plain(&hal, "anything")));
        assert!(block_on(login.check_proof(&hal, "00", "00")));
        assert!(login.challenge(&hal).is_none());
        assert!(caller(&login, &hal, None, false).authorized());
    }

    #[test]
    fn plain_password_right_and_wrong() {
        let (login, hal) = with_password();
        assert!(login.password_set());
        // stored as text, the derived key and not the password
        let text = hal.text(Key::WebPassword).unwrap();
        assert!(text.starts_with("pbkdf2$10000$"));
        assert!(!text.contains(PASSWORD));
        let t0 = hal.now_ms();
        assert!(block_on(login.check_plain(&hal, PASSWORD)));
        assert_eq!(hal.now_ms(), t0, "right: no delay");
        assert!(!block_on(login.check_plain(&hal, "wrong horse")));
        assert_eq!(hal.now_ms(), t0 + FAILURE_DELAY_MS, "wrong: failure delay");
        // the right one is cached, and still right after a wrong one
        assert!(block_on(login.check_plain(&hal, PASSWORD)));
    }

    #[test]
    fn basic_password_makes_an_authorized_caller() {
        let (login, hal) = with_password();
        assert!(!block_on(login.caller(&hal, None, None)).authorized());
        let good = "Basic YWRtaW46Y29ycmVjdCBob3JzZQ=="; // admin:correct horse
        assert!(block_on(login.caller(&hal, Some(good), None)).authorized());
        let bad = "Basic YWRtaW46d3Jvbmc="; // admin:wrong
        let caller = block_on(login.caller(&hal, Some(bad), None));
        assert!(!caller.basic && !caller.authorized());
    }

    #[test]
    fn challenge_and_proof() {
        let (login, hal) = with_password();
        let c = login.challenge(&hal).unwrap();
        let t0 = hal.now_ms();
        assert!(block_on(login.check_proof(
            &hal,
            &c.nonce,
            &answer(&c, PASSWORD)
        )));
        assert_eq!(hal.now_ms(), t0);
        // the nonce is used up
        assert!(!block_on(login.check_proof(
            &hal,
            &c.nonce,
            &answer(&c, PASSWORD)
        )));
        assert_eq!(hal.now_ms(), t0 + FAILURE_DELAY_MS);
        // a wrong password
        let c = login.challenge(&hal).unwrap();
        assert!(!block_on(login.check_proof(
            &hal,
            &c.nonce,
            &answer(&c, "wrong horse")
        )));
        assert_eq!(hal.now_ms(), t0 + 2 * FAILURE_DELAY_MS);
        // an expired nonce
        let c = login.challenge(&hal).unwrap();
        hal.advance_ms(session::NONCE_MS + 1);
        assert!(!block_on(login.check_proof(
            &hal,
            &c.nonce,
            &answer(&c, PASSWORD)
        )));
    }

    #[test]
    fn sessions_follow_the_clock() {
        let (login, hal) = with_password();
        let id = login.new_session(&hal);
        assert!(login.session_active(&hal, &id));
        let c = caller(&login, &hal, Some(id), false);
        assert!(c.authorized() && c.active_session() == Some(id));
        login.logout(&id);
        assert!(!login.session_active(&hal, &id));
        let id = login.new_session(&hal);
        hal.advance_ms(session::IDLE_MS + 1);
        assert!(!login.session_active(&hal, &id));
    }

    #[test]
    fn changing_the_password_needs_the_current_one() {
        let (login, hal) = with_password();
        let anonymous = caller(&login, &hal, None, false);
        let plain = |p: &str| PasswordOp::Plain(p.into());
        let result = block_on(login.set_password(&hal, plain("new password"), &anonymous));
        assert!(matches!(result, Err(SetError::Forbidden(_))));
        let result = block_on(login.set_password(&hal, PasswordOp::Remove(None), &anonymous));
        assert!(matches!(result, Err(SetError::Forbidden(_))));
        assert!(block_on(login.check_plain(&hal, PASSWORD)));

        // with the proof of the current password
        let c = login.challenge(&hal).unwrap();
        let op = PasswordOp::Remove(Some((c.nonce.clone(), answer(&c, "wrong horse"))));
        let result = block_on(login.set_password(&hal, op, &anonymous));
        assert!(matches!(result, Err(SetError::Forbidden(_))));
        assert!(login.password_set());
        let c = login.challenge(&hal).unwrap();
        let op = PasswordOp::Remove(Some((c.nonce.clone(), answer(&c, PASSWORD))));
        block_on(login.set_password(&hal, op, &anonymous)).unwrap();
        assert!(!login.password_set());
        assert_eq!(hal.text(Key::WebPassword), None);
    }

    #[test]
    fn change_sealed_with_the_current_key() {
        let (login, hal) = with_password();
        let anonymous = caller(&login, &hal, None, false);
        let c = login.challenge(&hal).unwrap();
        let old = proto::derive(
            c.scheme,
            PASSWORD,
            &proto::unhex(&c.salt).unwrap(),
            c.iterations,
        );
        let nonce = proto::unhex(&c.nonce).unwrap();
        let new = proto::derive(Scheme::Pbkdf2, "new password", &[4; 16], 20_000);
        let sealed = proto::seal_key(&old, &nonce, &new);
        let op = |mac: &[u8; 32]| PasswordOp::Change {
            nonce: c.nonce.clone(),
            iterations: 20_000,
            salt: proto::hex(&[4; 16]),
            key: proto::hex(&sealed),
            mac: proto::hex(mac),
        };
        let t0 = hal.now_ms();
        let result = block_on(login.set_password(&hal, op(&[0; 32]), &anonymous));
        assert!(matches!(result, Err(SetError::Forbidden(_))));
        assert_eq!(hal.now_ms(), t0 + FAILURE_DELAY_MS);
        // the nonce was used up by the failed try: ask for a new one
        let c2 = login.challenge(&hal).unwrap();
        let nonce2 = proto::unhex(&c2.nonce).unwrap();
        let sealed = proto::seal_key(&old, &nonce2, &new);
        let mac = proto::change_mac(&old, &nonce2, 20_000, &[4; 16], &sealed);
        let op = PasswordOp::Change {
            nonce: c2.nonce.clone(),
            iterations: 20_000,
            salt: proto::hex(&[4; 16]),
            key: proto::hex(&sealed),
            mac: proto::hex(&mac),
        };
        block_on(login.set_password(&hal, op, &anonymous)).unwrap();
        assert!(!block_on(login.check_plain(&hal, PASSWORD)));
        assert!(block_on(login.check_plain(&hal, "new password")));
    }

    #[test]
    fn client_derived_key_is_set_by_an_authorized_caller_only() {
        let (login, hal) = (Login::new(), Mem::new());
        let key = proto::derive(Scheme::Pbkdf2, "client side", &[9; 16], 10_000);
        let op = || PasswordOp::Key {
            iterations: 10_000,
            salt: proto::hex(&[9; 16]),
            key: proto::hex(&key),
        };
        let anonymous = caller(&login, &hal, None, false);
        block_on(login.set_password(&hal, op(), &anonymous)).unwrap();
        assert!(block_on(login.check_plain(&hal, "client side")));
        // now protected
        let anonymous = caller(&login, &hal, None, false);
        let result = block_on(login.set_password(&hal, op(), &anonymous));
        assert!(matches!(result, Err(SetError::Forbidden(_))));
        // too few iterations
        let basic = caller(&login, &hal, None, true);
        let bad = PasswordOp::Key {
            iterations: 10,
            salt: proto::hex(&[9; 16]),
            key: proto::hex(&key),
        };
        let result = block_on(login.set_password(&hal, bad, &basic));
        assert!(matches!(result, Err(SetError::Invalid(_))));
    }

    #[test]
    fn password_rules_are_checked() {
        let (login, hal) = (Login::new(), Mem::new());
        let result =
            block_on(login.set_password(&hal, PasswordOp::Plain("short".into()), &Caller::CONSOLE));
        assert!(matches!(result, Err(SetError::Invalid(_))));
        assert!(!login.password_set());
    }

    #[test]
    fn other_sessions_end_when_the_password_changes() {
        let (login, hal) = with_password();
        let mine = login.new_session(&hal);
        let other = login.new_session(&hal);
        let me = caller(&login, &hal, Some(mine), false);
        assert!(me.authorized());
        let op = PasswordOp::Plain("another password".into());
        // a session alone does not allow it ...
        let result = block_on(login.set_password(&hal, op, &me));
        assert!(matches!(result, Err(SetError::Forbidden(_))));
        // ... with the password by Basic it does, keeping the caller's own
        let me = Caller { basic: true, ..me };
        let op = PasswordOp::Plain("another password".into());
        block_on(login.set_password(&hal, op, &me)).unwrap();
        assert!(login.session_active(&hal, &mine));
        assert!(!login.session_active(&hal, &other));
    }

    #[test]
    fn button_login() {
        let (login, hal) = with_password();
        assert!(matches!(
            login.start_button(&hal),
            Err(ButtonError::NoButton)
        ));
        hal.button.set(true);
        hal.confirm_waiting.set(Some(5000));
        assert!(
            matches!(login.start_button(&hal), Err(ButtonError::Busy(b)) if b.remaining_ms == 5000)
        );
        hal.confirm_waiting.set(None);
        let id = login.start_button(&hal).unwrap();
        assert!(login.button_pending_ms(&hal).is_some());
        assert!(!login.session_active(&hal, &id));
        login.press(&hal);
        assert!(login.session_active(&hal, &id));
        assert_eq!(login.button_pending_ms(&hal), None);
        // a button session may set a new password without the old one
        let c = caller(&login, &hal, Some(id), false);
        let op = PasswordOp::Plain("button password".into());
        block_on(login.set_password(&hal, op, &c)).unwrap();
        assert!(block_on(login.check_plain(&hal, "button password")));
        // without a password there is no button login
        let none = Login::new();
        assert!(matches!(
            none.start_button(&hal),
            Err(ButtonError::NoPassword)
        ));
    }

    #[test]
    fn allow_plain_is_persisted() {
        let (login, hal) = with_password();
        block_on(login.set_allow_plain(&hal, false)).unwrap();
        assert!(!login.allow_plain());
        assert_eq!(hal.byte(Key::AllowPlain), Some(0));
        let t0 = hal.now_ms();
        assert!(!block_on(login.check_plain(&hal, PASSWORD)));
        assert_eq!(hal.now_ms(), t0 + FAILURE_DELAY_MS);
        // a restart
        let again = Login::new();
        block_on(again.load(&hal));
        assert!(again.password_set());
        assert!(!again.allow_plain());
        block_on(again.set_allow_plain(&hal, true)).unwrap();
        assert_eq!(hal.byte(Key::AllowPlain), Some(1));
        assert!(block_on(again.check_plain(&hal, PASSWORD)));
    }

    #[test]
    fn password_survives_a_restart() {
        let (_, hal) = with_password();
        let again = Login::new();
        block_on(again.load(&hal));
        assert!(block_on(again.check_plain(&hal, PASSWORD)));
        assert!(!block_on(again.check_plain(&hal, "wrong horse")));
    }

    #[test]
    fn unreadable_stored_password_fails_closed() {
        let hal = Mem::new();
        hal.put_str(Key::WebPassword, "garbage");
        let login = Login::new();
        block_on(login.load(&hal));
        assert!(login.password_set());
        assert!(!block_on(login.check_plain(&hal, "garbage")));
        assert!(!block_on(login.check_plain(&hal, PASSWORD)));
    }

    #[test]
    fn storage_failure_is_reported() {
        let (login, hal) = with_password();
        hal.fail_writes.set(true);
        let result = block_on(login.set_allow_plain(&hal, false));
        assert!(matches!(result, Err(SetError::Storage)));
        assert!(login.allow_plain(), "unchanged");
        let op = PasswordOp::Plain("another password".into());
        let result = block_on(login.set_password(&hal, op, &Caller::CONSOLE));
        assert!(matches!(result, Err(SetError::Storage)));
        // the old password still works
        assert!(block_on(login.check_plain(&hal, PASSWORD)));
    }
}
