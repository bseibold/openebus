//! The WebSocket session with an in-memory connection, a fake bus and a
//! fake host.

extern crate std;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::convert::Infallible;
use core::future::{pending, poll_fn};
use core::task::Poll;

use edge_ws::FrameType;
use embassy_futures::block_on;
use embedded_io_async::{ErrorType, Read, Write};
use openebus_api::auth::{Challenge, Scheme};
use openebus_api::{ResultMsg, TelegramMsg};

use super::*;
use crate::config::DEFAULT;

/// The bus side as a script: what the session receives, what it asked for.
#[derive(Default)]
struct BusLog {
    /// Waiting for the session (events and results).
    incoming: RefCell<VecDeque<Incoming>>,
    requests: RefCell<Vec<SendRequest>>,
    broadcasts: RefCell<Vec<FromDevice>>,
    /// The queue takes this many more requests.
    room: Cell<usize>,
    /// A request is answered with `ok` at once.
    answer: Cell<bool>,
    /// The script is over: the client closes the connection.
    done: Cell<bool>,
    /// An empty queue ends the script (else the session waits for ever).
    finish_when_idle: Cell<bool>,
    opened: Cell<usize>,
    open_error: Cell<Option<OpenError>>,
}

struct FakeBus(Rc<BusLog>);

struct FakeSession(Rc<BusLog>);

impl BusSession for FakeSession {
    async fn next(&mut self) -> Incoming {
        let next = self.0.incoming.borrow_mut().pop_front();
        match next {
            Some(incoming) => incoming,
            None => {
                if self.0.finish_when_idle.get() {
                    self.0.done.set(true);
                }
                pending().await
            }
        }
    }
}

impl Bus for FakeBus {
    type Session = FakeSession;
    const MAX_CLIENTS: usize = 2;

    fn open(&self, _conn: u32) -> Result<FakeSession, OpenError> {
        if let Some(e) = self.0.open_error.get() {
            return Err(e);
        }
        self.0.opened.set(self.0.opened.get() + 1);
        Ok(FakeSession(self.0.clone()))
    }

    fn request(&self, request: SendRequest) -> bool {
        if self.0.room.get() == 0 {
            return false;
        }
        self.0.room.set(self.0.room.get() - 1);
        if self.0.answer.get() {
            self.0
                .incoming
                .borrow_mut()
                .push_back(Incoming::Result(FromDevice::Result(ResultMsg::ok(
                    request.id, None,
                ))));
        }
        self.0.requests.borrow_mut().push(request);
        true
    }

    fn broadcast(&self, msg: FromDevice) {
        self.0.broadcasts.borrow_mut().push(msg);
    }

    fn signal(&self) -> bool {
        true
    }
}

struct FakeHost {
    password: bool,
    /// The upgrade request's session is active.
    session_active: Cell<bool>,
    /// The proof (and password) the login accepts.
    secret: &'static str,
    config: Cell<openebus_api::Config>,
    now: Cell<u64>,
    /// How many sleeps complete at once (else they wait for ever).
    ticks: Cell<u32>,
    sleeps: Cell<u32>,
    activity: Cell<u32>,
}

impl Default for FakeHost {
    fn default() -> Self {
        Self {
            password: false,
            session_active: Cell::new(false),
            secret: "secret",
            config: Cell::new(DEFAULT),
            now: Cell::new(5000),
            ticks: Cell::new(0),
            sleeps: Cell::new(0),
            activity: Cell::new(0),
        }
    }
}

impl Host for FakeHost {
    fn identity(&self) -> (&str, &str) {
        ("1.2.3", "testboard")
    }
    fn activity(&self) {
        self.activity.set(self.activity.get() + 1);
    }
    fn now_ms(&self) -> u64 {
        self.now.get()
    }
    async fn sleep_ms(&self, ms: u64) {
        if self.ticks.get() == 0 {
            return pending().await;
        }
        self.ticks.set(self.ticks.get() - 1);
        self.sleeps.set(self.sleeps.get() + 1);
        self.now.set(self.now.get() + ms);
    }
    fn config(&self) -> openebus_api::Config {
        self.config.get()
    }
    async fn set_config(&self, update: &ConfigUpdate) -> Result<Config, ErrorCode> {
        let new = self.config.get().apply(update)?;
        self.config.set(new);
        Ok(new)
    }
    fn password_set(&self) -> bool {
        self.password
    }
    fn session_active(&self, _id: &session::Id) -> bool {
        self.session_active.get()
    }
    fn challenge(&self) -> Option<Challenge> {
        self.password.then(|| Challenge {
            scheme: Scheme::Pbkdf2,
            iterations: 1,
            salt: "00".into(),
            nonce: "ab".into(),
        })
    }
    async fn check_plain(&self, password: &str) -> bool {
        password == self.secret
    }
    async fn check_proof(&self, nonce: &str, proof: &str) -> bool {
        nonce == "ab" && proof == self.secret
    }
}

/// The client's side of the connection: frames it sends, bytes it gets.
struct TestConn {
    bus: Rc<BusLog>,
    input: Vec<u8>,
    pos: usize,
    output: Vec<u8>,
    open: bool,
    keep_alive: Option<u64>,
    timeout: Option<Option<u64>>,
}

impl ErrorType for TestConn {
    type Error = Infallible;
}

impl Read for TestConn {
    async fn read(&mut self, buf: &mut [u8]) -> Result<usize, Infallible> {
        let n = buf.len().min(self.input.len() - self.pos);
        buf[..n].copy_from_slice(&self.input[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl Write for TestConn {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Infallible> {
        self.output.extend_from_slice(buf);
        Ok(buf.len())
    }
    async fn flush(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

impl Connection for TestConn {
    fn set_keep_alive(&mut self, secs: Option<u64>) {
        self.keep_alive = secs;
    }
    fn set_timeout(&mut self, secs: Option<u64>) {
        self.timeout = Some(secs);
    }
    fn peer(&self) -> impl core::fmt::Debug {
        "client"
    }
    async fn readable(&mut self) {
        // data, or the end of the script (the client closed)
        poll_fn(|_| {
            if self.pos < self.input.len() || self.bus.done.get() {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        })
        .await
    }
    fn is_open(&self) -> bool {
        self.open
    }
    async fn read_until(
        &mut self,
        buf: &mut [u8],
        _deadline_ms: u64,
    ) -> Option<Result<usize, Infallible>> {
        Some(self.read(buf).await)
    }
    async fn close(&mut self) {}
}

/// What a client sends.
enum Out<'a> {
    Text(&'a str),
    Ping(&'a [u8]),
    Binary(&'a [u8]),
    Close,
}

struct Buf(Vec<u8>);

impl ErrorType for Buf {
    type Error = Infallible;
}

impl Write for Buf {
    async fn write(&mut self, buf: &[u8]) -> Result<usize, Infallible> {
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    async fn flush(&mut self) -> Result<(), Infallible> {
        Ok(())
    }
}

/// Client frames, masked as the standard demands.
fn client_frames(frames: &[Out]) -> Vec<u8> {
    let mut out = Buf(Vec::new());
    for frame in frames {
        let (kind, payload) = match frame {
            Out::Text(t) => (FrameType::Text(false), t.as_bytes()),
            Out::Ping(p) => (FrameType::Ping, *p),
            Out::Binary(b) => (FrameType::Binary(false), *b),
            Out::Close => (FrameType::Close, &[][..]),
        };
        block_on(edge_ws::io::send(
            &mut out,
            kind,
            Some(0x1234_5678),
            payload,
        ))
        .unwrap();
    }
    out.0
}

/// The session's answer: the handshake and then the server frames; text
/// frames as JSON, others as `(type, payload)`.
struct Answer {
    head: String,
    frames: Vec<(FrameType, Vec<u8>)>,
}

impl Answer {
    fn texts(&self) -> Vec<serde_json::Value> {
        self.frames
            .iter()
            .filter(|(t, _)| matches!(t, FrameType::Text(_)))
            .map(|(_, p)| serde_json::from_slice(p).unwrap())
            .collect()
    }

    fn types(&self) -> Vec<String> {
        self.texts()
            .iter()
            .map(|v| v["type"].as_str().unwrap().to_string())
            .collect()
    }
}

fn parse(output: &[u8]) -> Answer {
    let end = output
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .map_or(output.len(), |i| i + 4);
    let head = String::from_utf8_lossy(&output[..end]).into_owned();
    let mut rest = &output[end..];
    let mut frames = Vec::new();
    let mut buf = [0u8; 1024];
    while let Ok((kind, len)) = block_on(edge_ws::io::recv(&mut rest, &mut buf)) {
        frames.push((kind, buf[..len].to_vec()));
    }
    Answer { head, frames }
}

struct Setup {
    state: State,
    host: FakeHost,
    bus: Rc<BusLog>,
}

impl Setup {
    fn new() -> Self {
        let bus = Rc::new(BusLog::default());
        bus.room.set(100);
        bus.answer.set(true);
        Self {
            state: State::new(),
            host: FakeHost::default(),
            bus,
        }
    }

    fn conn(&self, frames: &[Out]) -> TestConn {
        TestConn {
            bus: self.bus.clone(),
            input: client_frames(frames),
            pos: 0,
            output: Vec::new(),
            open: true,
            keep_alive: None,
            timeout: None,
        }
    }

    /// Serves a connection that sends `frames`; the script ends when the
    /// bus has nothing more.
    fn run_conn(&self, conn: &mut TestConn, basic: bool, session: Option<session::Id>) -> Answer {
        self.bus.finish_when_idle.set(true);
        block_on(serve(
            &self.state,
            &self.host,
            &FakeBus(self.bus.clone()),
            conn,
            "dGhlIHNhbXBsZSBub25jZQ==",
            basic,
            session,
        ));
        parse(&conn.output)
    }

    fn run(&self, frames: &[Out], basic: bool, session: Option<session::Id>) -> Answer {
        let mut conn = self.conn(frames);
        self.run_conn(&mut conn, basic, session)
    }
}

const SEND: &str = r#"{"type":"send","id":7,"dst":"08","pb":"07","sb":"04","data":"01"}"#;

#[test]
fn handshake_hello_and_status() {
    let s = Setup::new();
    let mut conn = s.conn(&[]);
    let a = s.run_conn(&mut conn, false, None);
    assert!(a.head.starts_with("HTTP/1.1 101 Switching Protocols"));
    assert!(a.head.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="));
    let texts = a.texts();
    assert_eq!(a.types(), ["hello", "status"]);
    assert_eq!(texts[0]["firmware"], "1.2.3");
    assert_eq!(texts[0]["board"], "testboard");
    assert_eq!(texts[0]["login_required"], false);
    assert_eq!(texts[1]["signal"], true);
    // no idle timeout, keep-alive probes
    assert_eq!(conn.timeout, Some(None));
    assert_eq!(conn.keep_alive, Some(30));
    assert_eq!(s.host.activity.get(), 2);
    assert_eq!(s.state.sessions(), 0);
}

#[test]
fn events_and_losses_are_forwarded() {
    let s = Setup::new();
    let telegram = TelegramMsg {
        ts: 5,
        src: openebus_api::Byte(0x30),
        dst: openebus_api::Byte(0x08),
        pb: openebus_api::Byte(7),
        sb: openebus_api::Byte(4),
        data: openebus_api::Hex(Vec::new()),
        response: None,
        unanswered: false,
        rejected: false,
    };
    s.bus.incoming.borrow_mut().extend([
        Incoming::Event(FromDevice::Telegram(telegram)),
        Incoming::Missed(3),
        Incoming::Event(FromDevice::Status { signal: false }),
    ]);
    let a = s.run(&[], false, None);
    assert_eq!(
        a.types(),
        ["hello", "status", "telegram", "missed", "status"]
    );
    assert_eq!(a.texts()[3]["events"], 3);
    assert_eq!(a.texts()[4]["signal"], false);
}

#[test]
fn send_gets_exactly_one_result() {
    let s = Setup::new();
    let a = s.run(&[Out::Text(SEND)], false, None);
    assert_eq!(a.types(), ["hello", "status", "result"]);
    assert_eq!(a.texts()[2]["id"], 7);
    assert_eq!(a.texts()[2]["ok"], true);
    let requests = s.bus.requests.borrow();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].id, 7);
    assert_eq!(requests[0].request.dst, 0x08);
    // the id of the connection comes from the state
    assert_eq!(requests[0].conn, 1);
    // the time is the last send (5 s uptime, plus one)
    assert_eq!(s.state.last_client_send_secs(), Some(5));
}

#[test]
fn a_full_queue_and_too_many_pending() {
    let s = Setup::new();
    s.bus.room.set(0);
    let a = s.run(&[Out::Text(SEND)], false, None);
    assert_eq!(a.texts()[2]["error"], "queue_full");
    assert_eq!(a.texts()[2]["id"], 7);

    // results that never come: the fifth send is refused by the session
    let s = Setup::new();
    s.bus.answer.set(false);
    let sends: Vec<String> = (1..=5)
        .map(|id| format!(r#"{{"type":"send","id":{id},"dst":"08","pb":"07","sb":"04"}}"#))
        .collect();
    let frames: Vec<Out> = sends.iter().map(|t| Out::Text(t)).collect();
    let a = s.run(&frames, false, None);
    assert_eq!(s.bus.requests.borrow().len(), PENDING_PER_CLIENT);
    let last = a.texts().pop().unwrap();
    assert_eq!(last["error"], "queue_full");
    assert_eq!(last["id"], 5);
}

#[test]
fn writes_need_a_login_when_a_password_is_set() {
    let mut s = Setup::new();
    s.host.password = true;
    let a = s.run(
        &[
            Out::Text(SEND),
            Out::Text(r#"{"type":"set_config","tx_enabled":true}"#),
        ],
        false,
        None,
    );
    let texts = a.texts();
    assert_eq!(texts[0]["login_required"], true);
    assert_eq!(texts[2]["type"], "result");
    assert_eq!(texts[2]["error"], "unauthorized");
    assert_eq!(texts[3]["type"], "error");
    assert_eq!(texts[3]["error"], "unauthorized");
    assert!(s.bus.requests.borrow().is_empty());
    assert!(!s.host.config().tx_enabled);

    // a challenge, a wrong and then the right proof, then the writes work
    let s = Setup {
        host: FakeHost {
            password: true,
            ..FakeHost::default()
        },
        ..Setup::new()
    };
    let a = s.run(
        &[
            Out::Text(r#"{"type":"login_challenge"}"#),
            Out::Text(r#"{"type":"login_proof","nonce":"ab","proof":"wrong"}"#),
            Out::Text(SEND),
            Out::Text(r#"{"type":"login_proof","nonce":"ab","proof":"secret"}"#),
            Out::Text(SEND),
            Out::Text(r#"{"type":"set_config","tx_enabled":true}"#),
        ],
        false,
        None,
    );
    assert_eq!(
        a.types(),
        [
            "hello",
            "status",
            "challenge",
            "error",
            "result",
            "config",
            "result"
        ]
    );
    let texts = a.texts();
    assert_eq!(texts[2]["nonce"], "ab");
    assert_eq!(texts[3]["error"], "unauthorized");
    assert_eq!(texts[4]["error"], "unauthorized");
    // the second send was queued and answered
    assert_eq!(texts[6]["ok"], true);
    assert_eq!(s.bus.requests.borrow().len(), 1);
    // set_config worked and was broadcast
    assert!(s.host.config().tx_enabled);
    assert!(matches!(
        s.bus.broadcasts.borrow().as_slice(),
        [FromDevice::Config(c)] if c.tx_enabled
    ));

    // plain login
    let s = Setup {
        host: FakeHost {
            password: true,
            ..FakeHost::default()
        },
        ..Setup::new()
    };
    let a = s.run(
        &[
            Out::Text(r#"{"type":"login","password":"secret"}"#),
            Out::Text(SEND),
        ],
        false,
        None,
    );
    assert_eq!(a.types(), ["hello", "status", "config", "result"]);
}

#[test]
fn basic_and_session_rights() {
    let mut s = Setup::new();
    s.host.password = true;
    // HTTP Basic on the upgrade: logged in from the start
    let a = s.run(&[Out::Text(SEND)], true, None);
    assert_eq!(a.texts()[0]["login_required"], false);
    assert_eq!(s.bus.requests.borrow().len(), 1);

    // a session cookie: rights while the session lasts
    let s = Setup {
        host: FakeHost {
            password: true,
            session_active: Cell::new(true),
            ..FakeHost::default()
        },
        ..Setup::new()
    };
    let a = s.run(&[Out::Text(SEND)], false, Some([1; 16]));
    assert_eq!(a.texts()[0]["login_required"], false);
    assert_eq!(s.bus.requests.borrow().len(), 1);
    let s = Setup {
        host: FakeHost {
            password: true,
            session_active: Cell::new(false),
            ..FakeHost::default()
        },
        ..Setup::new()
    };
    let a = s.run(&[Out::Text(SEND)], false, Some([1; 16]));
    assert_eq!(a.texts()[0]["login_required"], true);
    assert!(s.bus.requests.borrow().is_empty());
}

#[test]
fn login_without_a_password_and_bad_input() {
    let s = Setup::new();
    let a = s.run(
        &[
            Out::Text(r#"{"type":"login_challenge"}"#),
            Out::Text("not json"),
            Out::Binary(b"x"),
            Out::Text(r#"{"type":"set_config","address":"02"}"#),
        ],
        false,
        None,
    );
    // nothing to log in to: the settings
    assert_eq!(
        a.types(),
        ["hello", "status", "config", "error", "error", "error"]
    );
    let texts = a.texts();
    assert_eq!(texts[3]["error"], "invalid");
    assert_eq!(texts[4]["error"], "invalid");
    assert_eq!(texts[5]["error"], "invalid");
    assert_eq!(texts[5]["message"], "invalid settings");
}

#[test]
fn ping_close_and_the_end() {
    let s = Setup::new();
    let a = s.run(
        &[Out::Ping(b"hi"), Out::Close, Out::Text(SEND)],
        false,
        None,
    );
    let kinds: Vec<_> = a.frames.iter().map(|(t, _)| *t).collect();
    assert_eq!(kinds[2], FrameType::Pong);
    assert_eq!(a.frames[2].1, b"hi");
    assert_eq!(kinds[3], FrameType::Close);
    // after the close nothing is read any more
    assert_eq!(a.frames.len(), 4);
    assert!(s.bus.requests.borrow().is_empty());
    assert_eq!(s.state.sessions(), 0);
}

#[test]
fn an_idle_session_notices_a_closed_connection() {
    let s = Setup::new();
    s.host.ticks.set(3);
    let mut conn = s.conn(&[]);
    // the client has gone, but nothing says so: no data, no events
    conn.open = false;
    s.bus.finish_when_idle.set(false);
    block_on(serve(
        &s.state,
        &s.host,
        &FakeBus(s.bus.clone()),
        &mut conn,
        "k",
        false,
        None,
    ));
    // the first check ended the session, one second after the start
    assert_eq!(s.host.sleeps.get(), 1);
    assert_eq!(s.host.now.get(), 5000 + CLOSE_CHECK_MS);
    assert_eq!(s.state.sessions(), 0);

    // while it is open the checks go on, until the data comes
    let s = Setup::new();
    s.host.ticks.set(2);
    let mut conn = s.conn(&[]);
    s.bus.finish_when_idle.set(false);
    // end the script after the second check
    let bus = s.bus.clone();
    let host = &s.host;
    let fake = FakeBus(s.bus.clone());
    let run = serve(&s.state, host, &fake, &mut conn, "k", false, None);
    let mut run = core::pin::pin!(run);
    let mut polls = 0;
    block_on(poll_fn(|cx| {
        polls += 1;
        if host.sleeps.get() == 2 {
            bus.done.set(true);
        }
        run.as_mut().poll(cx)
    }));
    assert_eq!(s.host.sleeps.get(), 2);
    assert!(polls >= 2);
}

#[test]
fn the_session_limit() {
    let s = Setup::new();
    // two sessions are open (the fake allows 2)
    let a = s.state.take(2).unwrap();
    let b = s.state.take(2).unwrap();
    assert_eq!(s.state.sessions(), 2);
    let mut conn = s.conn(&[]);
    let answer = s.run_conn(&mut conn, false, None);
    assert!(answer.head.starts_with("HTTP/1.1 503 Service Unavailable"));
    assert!(String::from_utf8_lossy(&conn.output).contains("too many WebSocket clients"));
    assert!(answer.frames.is_empty());
    assert_eq!(s.bus.opened.get(), 0);
    // a session that ends frees its place
    drop(a);
    let answer = s.run(&[], false, None);
    assert!(answer.head.starts_with("HTTP/1.1 101"));
    assert_eq!(s.state.sessions(), 1);
    drop(b);
    assert_eq!(s.state.sessions(), 0);
}

#[test]
fn no_room_on_the_bus() {
    let s = Setup::new();
    s.bus.open_error.set(Some(OpenError::Subscribers));
    let a = s.run(&[], false, None);
    // too many subscribers: a close frame with code 1013 after the upgrade
    assert_eq!(a.frames.len(), 1);
    assert_eq!(a.frames[0].0, FrameType::Close);
    assert_eq!(a.frames[0].1, 1013u16.to_be_bytes());
    s.bus.open_error.set(Some(OpenError::Mailbox));
    let a = s.run(&[], false, None);
    assert!(a.frames.is_empty());
    assert_eq!(s.state.sessions(), 0);
}

#[test]
fn connection_ids_are_distinct_and_never_0() {
    let state = State::new();
    assert_eq!(state.next_conn(), 1);
    assert_eq!(state.next_conn(), 2);
    critical_section::with(|cs| state.next_conn.borrow(cs).set(u32::MAX));
    assert_eq!(state.next_conn(), u32::MAX);
    assert_eq!(state.next_conn(), 1);
    assert_eq!(state.last_client_send_secs(), None);
    state.sent(0);
    assert_eq!(state.last_client_send_secs(), Some(0));
}
