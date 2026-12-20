//! The WebSocket API session (`GET /ws`), independent of the hardware:
//! the framing, the session loop, the idle close check, the session limit
//! and the time of the last send. Message logic: [`crate::api`].
//!
//! What the session needs from the device is behind two traits: [`Bus`]
//! (the events of the eBUS, the queue of send requests, the mailbox for the
//! results of one client) and [`Host`] (login, settings, time). The
//! connection is a [`server::Connection`]. The firmware implements them
//! with its interrupts and embassy channels, the simulator with tokio.

use alloc::vec;
use core::cell::Cell;

use critical_section::Mutex;
use edge_ws::FrameType;
use embassy_futures::select::{Either3, select3};
use log::{info, warn};
use openebus_api::auth::Challenge;
use openebus_api::{Config, ConfigUpdate, ErrorCode, FromDevice};

use crate::api::{self, Command, SendRequest};
use crate::http::ws_handshake_response;
use crate::server::{self, Connection};
use crate::session;

/// Max size of a received message.
pub const MAX_MESSAGE: usize = 512;

/// How often an idle session checks whether the client closed the
/// connection: waiting for data does not notice a close (smoltcp only wakes
/// readers for data), so without bus events a closed session would hold its
/// HTTP worker forever.
pub const CLOSE_CHECK_MS: u64 = 1000;

/// Results a connection may wait for at once: more sends are refused
/// (`queue_full`), so its mailbox never overflows and no result is lost.
pub const PENDING_PER_CLIENT: usize = 4;

/// Seconds a TCP connection without traffic is kept alive by probes.
const KEEP_ALIVE_SECS: u64 = 30;

/// What a session receives from the bus side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Incoming {
    /// A broadcast message: telegram, bus error, status, settings.
    Event(FromDevice),
    /// The session fell behind and lost this many broadcast messages.
    Missed(u32),
    /// The result of a send request of this connection.
    Result(FromDevice),
}

/// Why a session cannot be opened on the bus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenError {
    /// No subscription to the events left.
    Subscribers,
    /// No mailbox left.
    Mailbox,
}

/// One connection's side of the bus: its subscription to the events and its
/// mailbox. Dropping it frees both (results still arriving are dropped).
#[allow(async_fn_in_trait)]
pub trait BusSession {
    /// The next message for the client: the events and the results of its
    /// sends, in whatever order they come. Cancel-safe.
    async fn next(&mut self) -> Incoming;
}

/// The eBUS as the sessions see it.
pub trait Bus {
    type Session: BusSession;
    /// At most this many sessions at once.
    const MAX_CLIENTS: usize;
    /// Subscribes connection `conn` (not 0): events and a mailbox for the
    /// results of its sends.
    fn open(&self, conn: u32) -> Result<Self::Session, OpenError>;
    /// Queues a send request for the bus driver; its result goes to the
    /// mailbox of the connection. `false` if the queue is full.
    fn request(&self, request: SendRequest) -> bool;
    /// Publishes a message to all sessions.
    fn broadcast(&self, msg: FromDevice);
    /// The bus signal (SYN symbols) is present.
    fn signal(&self) -> bool;
}

/// What the sessions need from the rest of the device.
#[allow(async_fn_in_trait)]
pub trait Host {
    /// Firmware version and board name, for the greeting.
    fn identity(&self) -> (&str, &str);
    /// A message was sent (the network LED).
    fn activity(&self) {}
    /// Milliseconds since boot.
    fn now_ms(&self) -> u64;
    /// Completes after `ms` milliseconds.
    async fn sleep_ms(&self, ms: u64);
    fn config(&self) -> Config;
    /// Validates, applies and persists new settings.
    async fn set_config(&self, update: &ConfigUpdate) -> Result<Config, ErrorCode>;
    fn password_set(&self) -> bool;
    /// Whether the session of the upgrade request is still active.
    fn session_active(&self, id: &session::Id) -> bool;
    /// A login challenge; `None` without a password.
    fn challenge(&self) -> Option<Challenge>;
    async fn check_plain(&self, password: &str) -> bool;
    async fn check_proof(&self, nonce: &str, proof: &str) -> bool;
}

/// What all sessions share: their number, the connection ids, the time of the
/// last send.
pub struct State {
    sessions: Mutex<Cell<usize>>,
    next_conn: Mutex<Cell<u32>>,
    /// Uptime in seconds, plus one; 0 = never.
    last_send: Mutex<Cell<u32>>,
}

impl Default for State {
    fn default() -> Self {
        Self::new()
    }
}

impl State {
    pub const fn new() -> Self {
        Self {
            sessions: Mutex::new(Cell::new(0)),
            next_conn: Mutex::new(Cell::new(1)),
            last_send: Mutex::new(Cell::new(0)),
        }
    }

    /// Uptime (seconds) when a client last had the adapter send on the bus;
    /// an automatic update waits while this is recent.
    pub fn last_client_send_secs(&self) -> Option<u64> {
        critical_section::with(|cs| self.last_send.borrow(cs).get())
            .checked_sub(1)
            .map(u64::from)
    }

    /// Open sessions.
    pub fn sessions(&self) -> usize {
        critical_section::with(|cs| self.sessions.borrow(cs).get())
    }

    fn take(&self, max: usize) -> Option<Slot<'_>> {
        critical_section::with(|cs| {
            let n = self.sessions.borrow(cs);
            (n.get() < max).then(|| {
                n.set(n.get() + 1);
                Slot(self)
            })
        })
    }

    fn next_conn(&self) -> u32 {
        critical_section::with(|cs| {
            let next = self.next_conn.borrow(cs);
            let id = next.get();
            next.set(id.wrapping_add(1).max(1));
            id
        })
    }

    fn sent(&self, now_ms: u64) {
        let secs = u32::try_from(now_ms / 1000).unwrap_or(u32::MAX);
        critical_section::with(|cs| self.last_send.borrow(cs).set(secs.saturating_add(1)));
    }
}

/// A session's place among the allowed; freed on drop.
struct Slot<'a>(&'a State);

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        critical_section::with(|cs| {
            let n = self.0.sessions.borrow(cs);
            n.set(n.get().saturating_sub(1));
        });
    }
}

async fn send<C: Connection>(host: &impl Host, conn: &mut C, msg: &FromDevice) -> Result<(), ()> {
    host.activity();
    let text = serde_json::to_string(msg).map_err(|_| ())?;
    edge_ws::io::send(&mut *conn, FrameType::Text(false), None, text.as_bytes())
        .await
        .map_err(|_| ())
}

/// Serves `GET /ws`: completes the upgrade and serves the connection until it
/// closes (or answers 503 if there are [`Bus::MAX_CLIENTS`] sessions).
/// `basic`: the upgrade request had the right password (HTTP Basic; for the
/// whole connection); `session`: its session cookie (rights while the
/// session lasts).
pub async fn serve<C: Connection, B: Bus>(
    state: &State,
    host: &impl Host,
    bus: &B,
    conn: &mut C,
    key: &str,
    basic: bool,
    session: Option<session::Id>,
) {
    let Some(_slot) = state.take(B::MAX_CLIENTS) else {
        warn!("API: too many WebSocket clients");
        let _ = server::respond(
            conn,
            "503 Service Unavailable",
            "application/json",
            br#"{"error":"too many WebSocket clients"}"#,
        )
        .await;
        return;
    };
    run(state, host, bus, conn, key, basic, session).await;
}

async fn run<C: Connection>(
    state: &State,
    host: &impl Host,
    bus: &impl Bus,
    conn: &mut C,
    key: &str,
    basic: bool,
    session: Option<session::Id>,
) {
    // checked for every message: a session ends, a password is set or removed
    let allowed = |authorized: bool| {
        authorized || !host.password_set() || session.is_some_and(|id| host.session_active(&id))
    };
    if conn
        .write_all(ws_handshake_response(key).as_bytes())
        .await
        .is_err()
    {
        return;
    }
    // no idle timeout: clients may just listen
    conn.set_timeout(None);
    conn.set_keep_alive(Some(KEEP_ALIVE_SECS));

    let id = state.next_conn();
    let mut events = match bus.open(id) {
        Ok(events) => events,
        Err(OpenError::Subscribers) => {
            warn!("API: too many clients");
            let _ =
                edge_ws::io::send(&mut *conn, FrameType::Close, None, &1013u16.to_be_bytes()).await;
            return;
        }
        Err(OpenError::Mailbox) => {
            // cannot happen: one mailbox per slot
            warn!("API: no mailbox free");
            return;
        }
    };
    info!("API client {id} connected: {:?}", conn.peer());

    let (firmware, board) = host.identity();
    let hello = api::hello(firmware, board, host.config(), !allowed(basic));
    // the signal is only published on changes: tell a new client the current state
    let signal = bus.signal();
    if send(host, conn, &hello).await.is_ok()
        && send(host, conn, &FromDevice::Status { signal })
            .await
            .is_ok()
    {
        serve_open(state, host, bus, conn, id, &mut events, basic, &allowed).await;
    }
    drop(events);
    info!("API client {id} disconnected");
}

/// Serves an open session until the client goes.
#[allow(clippy::too_many_arguments)]
async fn serve_open<C: Connection, S: BusSession>(
    state: &State,
    host: &impl Host,
    bus: &impl Bus,
    conn: &mut C,
    id: u32,
    events: &mut S,
    mut authorized: bool,
    allowed: &impl Fn(bool) -> bool,
) {
    // sends whose result has not been passed on yet
    let mut pending = 0usize;

    let mut buf = vec![0u8; MAX_MESSAGE];
    let mut next_check = host.now_ms() + CLOSE_CHECK_MS;
    loop {
        // wait without consuming bytes, so a frame is never read half
        let wait = next_check.saturating_sub(host.now_ms());
        match select3(conn.readable(), events.next(), host.sleep_ms(wait)).await {
            Either3::Third(()) => {
                // the client closed (FIN) or the connection died (keep-alive)
                next_check = host.now_ms() + CLOSE_CHECK_MS;
                if !conn.is_open() {
                    break;
                }
            }
            Either3::First(()) => {
                let (frame, len) = match edge_ws::io::recv(&mut *conn, &mut buf).await {
                    Ok(frame) => frame,
                    Err(_) => break,
                };
                let reply = match frame {
                    FrameType::Text(false) => {
                        let may = allowed(authorized);
                        match api::handle_message(&buf[..len], id, &host.config(), may) {
                            Command::Login(password) => {
                                authorized = host.check_plain(&password).await;
                                Some(login_reply(host, allowed(authorized)))
                            }
                            Command::LoginChallenge => Some(match host.challenge() {
                                Some(challenge) => FromDevice::Challenge(challenge),
                                // nothing to log in to
                                None => api::logged_in(&host.config()),
                            }),
                            Command::LoginProof { nonce, proof } => {
                                authorized = host.check_proof(&nonce, &proof).await;
                                Some(login_reply(host, allowed(authorized)))
                            }
                            Command::Send(request) if pending >= PENDING_PER_CLIENT => {
                                Some(api::queue_full(request.id))
                            }
                            command => {
                                let is_send = matches!(command, Command::Send(_));
                                let reply = execute(state, host, bus, command).await;
                                // accepted: exactly one result will follow
                                if is_send && reply.is_none() {
                                    pending += 1;
                                }
                                reply
                            }
                        }
                    }
                    FrameType::Ping => {
                        let payload = buf[..len].to_vec();
                        if edge_ws::io::send(&mut *conn, FrameType::Pong, None, &payload)
                            .await
                            .is_err()
                        {
                            break;
                        }
                        None
                    }
                    FrameType::Pong => None,
                    FrameType::Close => {
                        let _ = edge_ws::io::send(&mut *conn, FrameType::Close, None, &[]).await;
                        break;
                    }
                    _ => Some(api::unsupported_frame()),
                };
                if let Some(reply) = reply
                    && send(host, conn, &reply).await.is_err()
                {
                    break;
                }
            }
            Either3::Second(Incoming::Result(result)) => {
                pending = pending.saturating_sub(1);
                if send(host, conn, &result).await.is_err() {
                    break;
                }
            }
            Either3::Second(Incoming::Event(msg)) => {
                if send(host, conn, &msg).await.is_err() {
                    break;
                }
            }
            Either3::Second(Incoming::Missed(events)) => {
                // a slow client (or a busy adapter): tell it
                warn!("API client {id} missed {events} events");
                if send(host, conn, &FromDevice::Missed { events })
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }
    }
}

fn login_reply(host: &impl Host, ok: bool) -> FromDevice {
    if ok {
        api::logged_in(&host.config())
    } else {
        api::unauthorized()
    }
}

/// Carries out a [`Command`]; returns a direct reply, if any.
async fn execute(
    state: &State,
    host: &impl Host,
    bus: &impl Bus,
    command: Command,
) -> Option<FromDevice> {
    match command {
        Command::Reply(reply) => Some(reply),
        Command::Send(request) => {
            state.sent(host.now_ms());
            let id = request.id;
            (!bus.request(request)).then(|| api::queue_full(id))
        }
        Command::SetConfig(update) => match host.set_config(&update).await {
            Ok(new) => {
                // all clients learn about the change
                bus.broadcast(FromDevice::Config(new));
                None
            }
            Err(error) => Some(api::config_rejected(error)),
        },
        // handled by the session (they change the connection's state)
        Command::Login(_) | Command::LoginChallenge | Command::LoginProof { .. } => None,
    }
}

#[cfg(test)]
#[path = "ws_tests.rs"]
mod tests;
