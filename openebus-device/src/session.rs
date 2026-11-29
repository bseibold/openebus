//! Login sessions of the web interface, the login nonces, and the login with
//! the push button. In RAM only: a restart ends all sessions.
//!
//! A session is a random 128-bit ID in the cookie [`COOKIE`]
//! (`HttpOnly; SameSite=Strict`), created by a password login or a button
//! login:
//!
//! - **password:** ends after [`IDLE_MS`] without requests, at the latest
//!   [`MAX_AGE_MS`] after the login;
//! - **button:** created *pending* by the client that asks for it, activated
//!   by a short press within [`PENDING_MS`], then valid for [`BUTTON_MS`]
//!   (not extended by use). While one is pending, no other button login can
//!   start: a press always activates the one the user started (another
//!   client gets told to wait, and its user not to press).
//!
//! At most [`MAX_SESSIONS`]; a new login drops the least recently used one.
//! Changing the password ends all but the session that changed it.

use alloc::vec::Vec;

/// Name of the session cookie.
pub const COOKIE: &str = "oe_session";
pub const ID_LEN: usize = 16;
pub type Id = [u8; ID_LEN];

pub const MAX_SESSIONS: usize = 4;
pub const IDLE_MS: u64 = 30 * 60 * 1000;
pub const MAX_AGE_MS: u64 = 12 * 60 * 60 * 1000;
/// A button login waits this long for the press.
pub const PENDING_MS: u64 = 60 * 1000;
/// A button session lasts this long after the press.
pub const BUTTON_MS: u64 = 10 * 60 * 1000;
/// A login nonce is valid this long, once.
pub const NONCE_MS: u64 = 60 * 1000;
pub const MAX_NONCES: usize = 4;

/// How a session was created.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Via {
    Password,
    Button,
}

/// A session as a request sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Info {
    pub via: Via,
    /// A button login waiting for the press (no rights yet).
    pub pending: bool,
    /// Milliseconds until it ends (or, pending, until the press is too late).
    pub remaining_ms: u64,
}

#[derive(Debug, Clone)]
struct Session {
    id: Id,
    via: Via,
    pending: bool,
    created: u64,
    last: u64,
}

impl Session {
    fn ends(&self) -> u64 {
        match (self.via, self.pending) {
            (Via::Button, true) => self.created + PENDING_MS,
            (Via::Button, false) => self.created + BUTTON_MS,
            (Via::Password, _) => (self.last + IDLE_MS).min(self.created + MAX_AGE_MS),
        }
    }
}

/// Why a button login cannot start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ButtonBusy {
    /// Milliseconds until the other one expires.
    pub remaining_ms: u64,
}

/// The sessions and nonces.
#[derive(Debug, Default)]
pub struct Sessions {
    sessions: Vec<Session>,
    nonces: Vec<([u8; 16], u64)>,
}

impl Sessions {
    pub const fn new() -> Self {
        Self {
            sessions: Vec::new(),
            nonces: Vec::new(),
        }
    }

    fn expire(&mut self, now: u64) {
        self.sessions.retain(|s| s.ends() > now);
        self.nonces.retain(|(_, t)| now < t + NONCE_MS);
    }

    fn insert(&mut self, session: Session) {
        if self.sessions.len() >= MAX_SESSIONS {
            // the least recently used; a pending button login stays (it
            // ends soon, and dropping it would let a flood of logins hide
            // whose press it is)
            if let Some(i) = self
                .sessions
                .iter()
                .enumerate()
                .filter(|(_, s)| !s.pending)
                .min_by_key(|(_, s)| s.last)
                .map(|(i, _)| i)
            {
                self.sessions.remove(i);
            }
        }
        self.sessions.push(session);
    }

    /// A password login succeeded: a new session `id` (random, from the
    /// caller).
    pub fn login(&mut self, id: Id, now: u64) {
        self.expire(now);
        self.insert(Session {
            id,
            via: Via::Password,
            pending: false,
            created: now,
            last: now,
        });
    }

    /// Starts a button login with session `id`; refused while another is
    /// pending.
    pub fn start_button(&mut self, id: Id, now: u64) -> Result<(), ButtonBusy> {
        self.expire(now);
        if let Some(remaining_ms) = self.button_pending(now) {
            return Err(ButtonBusy { remaining_ms });
        }
        self.insert(Session {
            id,
            via: Via::Button,
            pending: true,
            created: now,
            last: now,
        });
        Ok(())
    }

    /// Milliseconds the pending button login still waits, if there is one.
    pub fn button_pending(&self, now: u64) -> Option<u64> {
        self.sessions
            .iter()
            .find(|s| s.pending && s.ends() > now)
            .map(|s| s.ends() - now)
    }

    /// A short press: activates the pending button login. Whether there was
    /// one.
    pub fn press(&mut self, now: u64) -> bool {
        self.expire(now);
        match self.sessions.iter_mut().find(|s| s.pending) {
            Some(s) => {
                s.pending = false;
                s.created = now;
                s.last = now;
                true
            }
            None => false,
        }
    }

    /// The session `id`, if it exists; a request with it counts as use.
    pub fn get(&mut self, id: &Id, now: u64) -> Option<Info> {
        self.expire(now);
        let s = self.sessions.iter_mut().find(|s| s.id == *id)?;
        if !s.pending {
            s.last = now;
        }
        Some(Info {
            via: s.via,
            pending: s.pending,
            remaining_ms: s.ends() - now,
        })
    }

    /// Whether `id` is an active session (not pending), without counting as
    /// use (a WebSocket checks this for every message).
    pub fn is_active(&mut self, id: &Id, now: u64) -> bool {
        self.expire(now);
        self.sessions.iter().any(|s| s.id == *id && !s.pending)
    }

    /// Ends the session `id` (logout).
    pub fn logout(&mut self, id: &Id) {
        self.sessions.retain(|s| s.id != *id);
    }

    /// Ends all sessions but `keep` (the password changed).
    pub fn end_all_except(&mut self, keep: Option<&Id>) {
        self.sessions.retain(|s| Some(&s.id) == keep);
    }

    /// Remembers a login nonce (random, from the caller); the oldest goes
    /// when there are too many.
    pub fn add_nonce(&mut self, nonce: [u8; 16], now: u64) {
        self.expire(now);
        if self.nonces.len() >= MAX_NONCES {
            self.nonces.remove(0);
        }
        self.nonces.push((nonce, now));
    }

    /// Uses up a nonce: whether it was given out and is still valid.
    pub fn take_nonce(&mut self, nonce: &[u8], now: u64) -> bool {
        self.expire(now);
        match self.nonces.iter().position(|(n, _)| n == nonce) {
            Some(i) => {
                self.nonces.remove(i);
                true
            }
            None => false,
        }
    }
}

/// The session ID of a `Cookie` header value.
pub fn from_cookie(header: &str) -> Option<Id> {
    header.split(';').find_map(|part| {
        let (name, value) = part.trim().split_once('=')?;
        if name != COOKIE {
            return None;
        }
        openebus_api::auth::unhex_array(value.trim())
    })
}

/// The `Set-Cookie` value for session `id` (`None`: delete the cookie).
pub fn set_cookie(id: Option<&Id>) -> alloc::string::String {
    match id {
        Some(id) => alloc::format!(
            "{COOKIE}={}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
            openebus_api::auth::hex(id),
            MAX_AGE_MS / 1000
        ),
        None => alloc::format!("{COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Id = [1; 16];
    const B: Id = [2; 16];
    const C: Id = [3; 16];

    #[test]
    fn password_sessions_idle_and_age() {
        let mut s = Sessions::new();
        s.login(A, 0);
        assert_eq!(s.get(&A, 1000).map(|i| i.via), Some(Via::Password));
        // used every 20 minutes: lives up to the maximum age
        let mut t = 0;
        while t + 20 * 60_000 < MAX_AGE_MS {
            t += 20 * 60_000;
            assert!(s.get(&A, t).is_some(), "{t}");
        }
        assert!(s.get(&A, MAX_AGE_MS).is_none());
        // idle too long
        s.login(B, 0);
        assert!(s.get(&B, IDLE_MS + 1).is_none());
        assert!(s.get(&C, 0).is_none());
    }

    #[test]
    fn button_login() {
        let mut s = Sessions::new();
        assert!(!s.press(0), "no pending login");
        s.start_button(A, 0).unwrap();
        let info = s.get(&A, 1000).unwrap();
        assert!(info.pending && info.via == Via::Button);
        assert!(!s.is_active(&A, 1000));
        // a second client must wait
        assert_eq!(
            s.start_button(B, 10_000),
            Err(ButtonBusy {
                remaining_ms: 50_000
            })
        );
        // the press activates the first one, for BUTTON_MS from the press
        assert!(s.press(20_000));
        assert!(s.is_active(&A, 20_000));
        assert_eq!(s.get(&A, 20_000).unwrap().remaining_ms, BUTTON_MS);
        // use does not extend it
        assert!(s.get(&A, 20_000 + BUTTON_MS - 1).is_some());
        assert!(s.get(&A, 20_000 + BUTTON_MS).is_none());
        // now another one can start
        assert!(s.start_button(B, 30_000).is_ok());
    }

    #[test]
    fn pending_expires() {
        let mut s = Sessions::new();
        s.start_button(A, 0).unwrap();
        assert!(!s.press(PENDING_MS), "too late");
        assert!(s.get(&A, PENDING_MS).is_none());
        assert!(s.start_button(B, PENDING_MS).is_ok());
    }

    #[test]
    fn full_table_drops_least_recently_used_but_not_pending() {
        let mut s = Sessions::new();
        s.start_button([9; 16], 0).unwrap();
        for i in 0..MAX_SESSIONS as u8 {
            s.login([10 + i; 16], 100 + u64::from(i));
        }
        assert!(s.button_pending(200).is_some(), "the pending one stays");
        assert!(s.get(&[10; 16], 200).is_none(), "the oldest went");
        assert!(s.get(&[13; 16], 200).is_some());
    }

    #[test]
    fn logout_and_password_change() {
        let mut s = Sessions::new();
        s.login(A, 0);
        s.login(B, 0);
        s.login(C, 0);
        s.logout(&A);
        assert!(s.get(&A, 1).is_none());
        s.end_all_except(Some(&B));
        assert!(s.get(&B, 1).is_some());
        assert!(s.get(&C, 1).is_none());
        s.end_all_except(None);
        assert!(s.get(&B, 1).is_none());
    }

    #[test]
    fn nonces_once_and_in_time() {
        let mut s = Sessions::new();
        s.add_nonce([7; 16], 0);
        assert!(s.take_nonce(&[7; 16], 1000));
        assert!(!s.take_nonce(&[7; 16], 1000), "only once");
        s.add_nonce([8; 16], 0);
        assert!(!s.take_nonce(&[8; 16], NONCE_MS), "too late");
        for i in 0..=MAX_NONCES as u8 {
            s.add_nonce([20 + i; 16], 0);
        }
        assert!(!s.take_nonce(&[20; 16], 1), "the oldest went");
        assert!(s.take_nonce(&[21; 16], 1));
    }

    #[test]
    fn cookies() {
        let header = "theme=dark; oe_session=01010101010101010101010101010101; x=y";
        assert_eq!(from_cookie(header), Some(A));
        assert_eq!(from_cookie("oe_session=zz"), None);
        assert_eq!(from_cookie("other=1"), None);
        let set = set_cookie(Some(&A));
        assert!(set.starts_with("oe_session=0101"));
        assert!(set.contains("HttpOnly") && set.contains("SameSite=Strict"));
        assert!(set_cookie(None).contains("Max-Age=0"));
    }
}
