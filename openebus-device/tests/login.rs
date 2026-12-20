//! Logging in: no password, HTTP Basic, the challenge and its proof, sessions,
//! the button, changing and removing the password.

use openebus_api::auth::{self as proto, Challenge, Scheme};
use openebus_device::auth::Caller;
use openebus_device::server::{ButtonLoginError, PasswordError, PasswordOp, Platform};
use openebus_device::session;
use openebus_device::testkit::{TestDevice, basic_header, cookie, login_proof};

const PASSWORD: &str = "correct horse";

/// A device with a password, set by the owner (no password was set before,
/// so anybody may).
fn with_password() -> TestDevice {
    let td = TestDevice::new();
    set_plain(&td, PASSWORD, &anonymous(&td)).unwrap();
    td
}

fn anonymous(td: &TestDevice) -> Caller {
    td.call(|p| p.caller(None, None))
}

fn basic(td: &TestDevice, password: &str) -> Caller {
    let header = basic_header(password);
    td.call(|p| p.caller(Some(&header), None))
}

fn with_session(td: &TestDevice, id: &session::Id) -> Caller {
    let cookie = cookie(id);
    td.call(|p| p.caller(None, Some(&cookie)))
}

fn set_plain(td: &TestDevice, password: &str, by: &Caller) -> Result<(), PasswordError> {
    td.call(|p| p.set_password(PasswordOp::Plain(password.into()), by))
}

/// Logs in with the plain password and returns the session.
fn login(td: &TestDevice, password: &str) -> session::Id {
    assert!(
        td.call(|p| p.check_plain(password)),
        "login with {password}"
    );
    td.platform().new_session()
}

fn challenge(td: &TestDevice) -> Challenge {
    serde_json::from_str(&td.platform().challenge_json().expect("a password is set")).unwrap()
}

#[test]
fn without_a_password_every_caller_may_change_things() {
    let td = TestDevice::new();
    assert!(!td.platform().password_set());
    assert!(anonymous(&td).authorized());
    assert!(
        td.platform().challenge_json().is_none(),
        "nothing to log in to"
    );
}

#[test]
fn the_first_password_can_be_set_by_anybody_and_then_locks_the_adapter() {
    let td = TestDevice::new();
    set_plain(&td, PASSWORD, &anonymous(&td)).unwrap();
    assert!(td.platform().password_set());
    assert!(!anonymous(&td).authorized());
}

#[test]
fn a_password_that_is_too_short_is_refused() {
    let td = TestDevice::new();
    let refused = set_plain(&td, "short", &anonymous(&td));
    assert!(
        matches!(refused, Err(PasswordError::Invalid(_))),
        "{refused:?}"
    );
    assert!(!td.platform().password_set());
}

#[test]
fn http_basic_with_the_right_password_authorizes_the_request() {
    let td = with_password();
    assert!(basic(&td, PASSWORD).authorized());
}

#[test]
fn a_wrong_basic_password_is_refused_after_a_second_against_guessing() {
    let td = with_password();
    let before = td.now_ms();
    assert!(!basic(&td, "wrong horse").authorized());
    assert_eq!(td.now_ms() - before, 1000);
    // the right one costs no waiting
    let before = td.now_ms();
    assert!(basic(&td, PASSWORD).authorized());
    assert_eq!(td.now_ms(), before);
}

#[test]
fn a_challenge_is_answered_with_a_proof_of_the_password_which_works_once() {
    let td = with_password();
    let c = challenge(&td);
    assert_eq!(c.scheme, Scheme::Pbkdf2);
    let proof = login_proof(&c, PASSWORD);
    assert!(td.call(|p| p.check_proof(&c.nonce, &proof)));
    // a recorded login must not work again
    assert!(!td.call(|p| p.check_proof(&c.nonce, &proof)));
}

#[test]
fn a_proof_of_the_wrong_password_is_refused_after_a_second() {
    let td = with_password();
    let c = challenge(&td);
    let wrong = login_proof(&c, "wrong horse");
    let before = td.now_ms();
    assert!(!td.call(|p| p.check_proof(&c.nonce, &wrong)));
    assert_eq!(td.now_ms() - before, 1000);
}

#[test]
fn a_session_authorizes_until_the_adapter_restarts() {
    let mut td = with_password();
    let id = login(&td, PASSWORD);
    assert!(with_session(&td, &id).authorized());

    td.reboot();
    assert!(td.platform().password_set(), "the password is stored");
    assert!(
        !with_session(&td, &id).authorized(),
        "sessions live in RAM: the old cookie is dead"
    );
}

#[test]
fn logging_out_ends_the_session() {
    let td = with_password();
    let id = login(&td, PASSWORD);
    td.platform().logout(&id);
    assert!(!with_session(&td, &id).authorized());
}

#[test]
fn an_idle_session_ends() {
    let td = with_password();
    let id = login(&td, PASSWORD);
    td.advance_ms(session::IDLE_MS + 1);
    assert!(!with_session(&td, &id).authorized());
}

#[test]
fn changing_the_password_with_basic_ends_every_session() {
    let td = with_password();
    let mine = login(&td, PASSWORD);
    let other = login(&td, PASSWORD);

    // the owner proves the current password with HTTP Basic, sets a new one
    set_plain(&td, "another password", &basic(&td, PASSWORD)).unwrap();
    assert!(
        !with_session(&td, &other).authorized(),
        "a stolen session must not survive"
    );
    assert!(
        !with_session(&td, &mine).authorized(),
        "the caller proved itself with Basic, it has no session of its own to keep"
    );
    assert!(td.call(|p| p.check_plain("another password")));
    assert!(!td.call(|p| p.check_plain(PASSWORD)));
}

#[test]
fn the_session_that_changes_the_password_stays_logged_in() {
    let td = with_password();
    let other = login(&td, PASSWORD);
    let id = td.platform().start_button_login().unwrap();
    td.press_button();
    set_plain(&td, "recovered password", &with_session(&td, &id)).unwrap();
    assert!(with_session(&td, &id).authorized());
    assert!(!with_session(&td, &other).authorized());
}

#[test]
fn a_new_password_needs_the_current_one() {
    let td = with_password();
    let refused = set_plain(&td, "another password", &anonymous(&td));
    assert!(
        matches!(refused, Err(PasswordError::Forbidden(_))),
        "{refused:?}"
    );
    // a session alone is not enough either: it may be a stolen cookie
    let id = login(&td, PASSWORD);
    let by_session = with_session(&td, &id);
    let refused = set_plain(&td, "another password", &by_session);
    assert!(
        matches!(refused, Err(PasswordError::Forbidden(_))),
        "{refused:?}"
    );
    assert!(td.call(|p| p.check_plain(PASSWORD)));
}

#[test]
fn a_password_change_sealed_with_the_current_key_is_accepted_without_basic() {
    let td = with_password();
    let c = challenge(&td);
    let old = proto::derive(
        c.scheme,
        PASSWORD,
        &proto::unhex(&c.salt).unwrap(),
        c.iterations,
    );
    let nonce = proto::unhex(&c.nonce).unwrap();
    let (salt, iterations) = ([4u8; 16], 20_000);
    let new = proto::derive(Scheme::Pbkdf2, "another password", &salt, iterations);
    let sealed = proto::seal_key(&old, &nonce, &new);
    let mac = proto::change_mac(&old, &nonce, iterations, &salt, &sealed);
    let op = PasswordOp::Change {
        nonce: c.nonce.clone(),
        iterations,
        salt: proto::hex(&salt),
        key: proto::hex(&sealed),
        mac: proto::hex(&mac),
    };
    let by = anonymous(&td);
    td.call(|p| p.set_password(op, &by)).unwrap();
    assert!(td.call(|p| p.check_plain("another password")));
}

#[test]
fn removing_the_password_needs_the_current_one() {
    let td = with_password();
    let by = anonymous(&td);
    let refused = td.call(|p| p.set_password(PasswordOp::Remove(None), &by));
    assert!(
        matches!(refused, Err(PasswordError::Forbidden(_))),
        "{refused:?}"
    );
    assert!(td.platform().password_set());

    // with Basic
    let by = basic(&td, PASSWORD);
    td.call(|p| p.set_password(PasswordOp::Remove(None), &by))
        .unwrap();
    assert!(!td.platform().password_set());
    assert!(anonymous(&td).authorized());
}

#[test]
fn removing_the_password_with_a_proof_of_it() {
    let td = with_password();
    let c = challenge(&td);
    let proof = login_proof(&c, PASSWORD);
    let op = PasswordOp::Remove(Some((c.nonce.clone(), proof)));
    let by = anonymous(&td);
    td.call(|p| p.set_password(op, &by)).unwrap();
    assert!(!td.platform().password_set());
}

#[test]
fn a_removed_password_stays_removed_after_a_reboot() {
    let mut td = with_password();
    let by = basic(&td, PASSWORD);
    td.call(|p| p.set_password(PasswordOp::Remove(None), &by))
        .unwrap();
    td.reboot();
    assert!(!td.platform().password_set());
}

#[test]
fn the_password_is_kept_over_a_reboot() {
    let mut td = with_password();
    td.reboot();
    assert!(basic(&td, PASSWORD).authorized());
    assert!(!basic(&td, "wrong horse").authorized());
}

#[test]
fn plain_passwords_can_be_refused_and_that_is_kept_over_a_reboot() {
    let mut td = with_password();
    assert!(td.platform().allow_plain());
    td.call(|p| p.set_allow_plain(false)).unwrap();
    assert!(!td.platform().allow_plain());
    // the right password in plain text is refused now (only proofs work)
    assert!(!basic(&td, PASSWORD).authorized());
    let c = challenge(&td);
    let proof = login_proof(&c, PASSWORD);
    assert!(td.call(|p| p.check_proof(&c.nonce, &proof)));

    td.reboot();
    assert!(!td.platform().allow_plain());
    assert!(!basic(&td, PASSWORD).authorized());
}

#[test]
fn a_button_login_waits_for_the_press_and_then_is_a_session() {
    let td = with_password();
    let id = td.platform().start_button_login().unwrap();
    assert!(td.platform().button_pending_ms().is_some());
    assert!(
        !with_session(&td, &id).authorized(),
        "pending: whoever started it is not logged in yet"
    );
    td.press_button();
    assert!(td.platform().button_pending_ms().is_none());
    assert!(with_session(&td, &id).authorized());
}

#[test]
fn a_button_login_that_is_not_confirmed_in_time_never_becomes_a_session() {
    let td = with_password();
    let id = td.platform().start_button_login().unwrap();
    td.advance_ms(session::PENDING_MS + 1);
    td.press_button();
    assert!(!with_session(&td, &id).authorized());
}

#[test]
fn a_button_session_may_set_a_new_password_without_the_old_one() {
    // this is how a forgotten password is recovered: physical access
    let td = with_password();
    let id = td.platform().start_button_login().unwrap();
    td.press_button();
    let by = with_session(&td, &id);
    set_plain(&td, "recovered password", &by).unwrap();
    assert!(td.call(|p| p.check_plain("recovered password")));
}

#[test]
fn a_button_login_needs_a_password_and_a_button() {
    let td = TestDevice::new();
    assert_eq!(
        td.platform().start_button_login().err(),
        Some(ButtonLoginError::NoPassword)
    );
    let td = with_password();
    td.set_button_present(false);
    assert_eq!(
        td.platform().start_button_login().err(),
        Some(ButtonLoginError::NoButton)
    );
}

#[test]
fn only_one_button_login_waits_at_a_time() {
    let td = with_password();
    td.platform().start_button_login().unwrap();
    assert!(matches!(
        td.platform().start_button_login().err(),
        Some(ButtonLoginError::Busy { .. })
    ));
}
