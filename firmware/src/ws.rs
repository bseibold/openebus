//! The WebSocket API (`GET /ws`): framing and connection handling.
//! Message logic: `openebus_device::api`.

use alloc::vec;
use core::sync::atomic::{AtomicU32, Ordering};

use edge_ws::FrameType;
use embassy_futures::select::{Either4, select4};
use embassy_net::tcp::State;
use embassy_net::tcp::TcpSocket;
use embassy_sync::pubsub::WaitResult;
use embassy_time::{Duration, Ticker};
use embedded_io_async::Write;
use log::{info, warn};
use openebus_api::FromDevice;
use openebus_device::api::{self, Command};
use openebus_device::http::ws_handshake_response;

use crate::{auth, board, bus, config};

/// Max size of a received message.
const MAX_MESSAGE: usize = 512;

/// How often an idle session checks whether the client closed the
/// connection: waiting for data does not notice a close (smoltcp only wakes
/// readers for data), so without bus events a closed session would hold its
/// HTTP worker forever.
const CLOSE_CHECK: Duration = Duration::from_secs(1);

/// Uptime in seconds (plus one, 0 = never) when a client last had the adapter
/// send on the eBUS; an automatic update waits while this is recent.
static LAST_SEND: AtomicU32 = AtomicU32::new(0);

/// Uptime (seconds) when a WebSocket client last sent on the bus.
pub fn last_client_send_secs() -> Option<u64> {
    LAST_SEND
        .load(Ordering::Relaxed)
        .checked_sub(1)
        .map(u64::from)
}

/// Open WebSocket sessions.
static SESSIONS: critical_section::Mutex<core::cell::Cell<usize>> =
    critical_section::Mutex::new(core::cell::Cell::new(0));

/// A WebSocket session's place among at most `max`; freed on drop.
pub struct Slot(());

impl Slot {
    pub fn take(max: usize) -> Option<Slot> {
        critical_section::with(|cs| {
            let n = SESSIONS.borrow(cs);
            (n.get() < max).then(|| {
                n.set(n.get() + 1);
                Slot(())
            })
        })
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        critical_section::with(|cs| {
            let n = SESSIONS.borrow(cs);
            n.set(n.get().saturating_sub(1));
        });
    }
}

static NEXT_CONN: AtomicU32 = AtomicU32::new(1);

fn next_conn() -> u32 {
    // load + store: no atomic read-modify-write on this target; a rare
    // duplicate id (two workers accepting at once) only misroutes a result
    let id = NEXT_CONN.load(Ordering::Relaxed);
    NEXT_CONN.store(id.wrapping_add(1).max(1), Ordering::Relaxed);
    id
}

async fn send(socket: &mut TcpSocket<'_>, msg: &FromDevice) -> Result<(), ()> {
    crate::leds::network_activity();
    let text = serde_json::to_string(msg).map_err(|_| ())?;
    edge_ws::io::send(&mut *socket, FrameType::Text(false), None, text.as_bytes())
        .await
        .map_err(|_| ())
}

/// Completes the upgrade and serves the connection until it closes.
/// `authorized`: the upgrade request had the right password (HTTP Basic;
/// for the whole connection); `session`: its active session cookie (rights
/// while the session lasts).
pub async fn session(
    socket: &mut TcpSocket<'_>,
    key: &str,
    authorized: bool,
    session: Option<openebus_device::session::Id>,
) {
    // checked for every message: a session ends, a password is set or removed
    let allowed = |authorized: bool| {
        authorized || !auth::password_set() || session.is_some_and(|id| auth::session_active(&id))
    };
    if socket
        .write_all(ws_handshake_response(key).as_bytes())
        .await
        .is_err()
    {
        return;
    }
    // no idle timeout: clients may just listen
    socket.set_timeout(None);
    socket.set_keep_alive(Some(embassy_time::Duration::from_secs(30)));

    let Ok(mut events) = bus::EVENTS.subscriber() else {
        warn!("API: too many clients");
        let _ =
            edge_ws::io::send(&mut *socket, FrameType::Close, None, &1013u16.to_be_bytes()).await;
        return;
    };
    let conn = next_conn();
    let Some(mailbox) = bus::Mailbox::claim(conn) else {
        // cannot happen: one mailbox per Slot
        warn!("API: no mailbox free");
        return;
    };
    info!(
        "API client {conn} connected: {:?}",
        socket.remote_endpoint()
    );

    let hello = api::hello(
        crate::FULL_VERSION,
        board::NAME,
        config::get(),
        !allowed(authorized),
    );
    // the signal is only published on changes: tell a new client the current state
    let signal = bus::stats().0.signal;
    if send(socket, &hello).await.is_ok()
        && send(socket, &FromDevice::Status { signal }).await.is_ok()
    {
        serve(socket, conn, mailbox, &mut events, authorized, &allowed).await;
    }
    mailbox.release();
    info!("API client {conn} disconnected");
}

/// Serves an open session until the client goes.
async fn serve(
    socket: &mut TcpSocket<'_>,
    conn: u32,
    mailbox: &bus::Mailbox,
    events: &mut bus::EventSubscriber,
    mut authorized: bool,
    allowed: &impl Fn(bool) -> bool,
) {
    // sends whose result has not been passed on yet
    let mut pending = 0usize;

    let mut buf = vec![0u8; MAX_MESSAGE];
    let mut close_check = Ticker::every(CLOSE_CHECK);
    loop {
        // wait without consuming bytes, so a frame is never read half
        match select4(
            socket.wait_read_ready(),
            events.next_message(),
            close_check.next(),
            mailbox.receive(),
        )
        .await
        {
            Either4::Third(()) => {
                // the client closed (FIN) or the connection died (keep-alive)
                if socket.state() != State::Established {
                    break;
                }
            }
            Either4::First(()) => {
                let (frame, len) = match edge_ws::io::recv(&mut *socket, &mut buf).await {
                    Ok(frame) => frame,
                    Err(_) => break,
                };
                let reply = match frame {
                    FrameType::Text(false) => {
                        let may = allowed(authorized);
                        match api::handle_message(&buf[..len], conn, &config::get(), may) {
                            Command::Login(password) => {
                                authorized = auth::check_plain(&password).await;
                                Some(if allowed(authorized) {
                                    api::logged_in(&config::get())
                                } else {
                                    api::unauthorized()
                                })
                            }
                            Command::LoginChallenge => Some(match auth::challenge() {
                                Some(challenge) => FromDevice::Challenge(challenge),
                                // nothing to log in to
                                None => api::logged_in(&config::get()),
                            }),
                            Command::LoginProof { nonce, proof } => {
                                authorized = auth::check_proof(&nonce, &proof).await;
                                Some(if allowed(authorized) {
                                    api::logged_in(&config::get())
                                } else {
                                    api::unauthorized()
                                })
                            }
                            Command::Send(request) if pending >= bus::PENDING_PER_CLIENT => {
                                Some(api::queue_full(request.id))
                            }
                            command => {
                                let is_send = matches!(command, Command::Send(_));
                                let reply = execute(command).await;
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
                        if edge_ws::io::send(&mut *socket, FrameType::Pong, None, &payload)
                            .await
                            .is_err()
                        {
                            break;
                        }
                        None
                    }
                    FrameType::Pong => None,
                    FrameType::Close => {
                        let _ = edge_ws::io::send(&mut *socket, FrameType::Close, None, &[]).await;
                        break;
                    }
                    _ => Some(api::unsupported_frame()),
                };
                if let Some(reply) = reply
                    && send(socket, &reply).await.is_err()
                {
                    break;
                }
            }
            Either4::Fourth(result) => {
                pending = pending.saturating_sub(1);
                if send(socket, &result).await.is_err() {
                    break;
                }
            }
            Either4::Second(WaitResult::Message(msg)) => {
                if send(socket, &msg).await.is_err() {
                    break;
                }
            }
            Either4::Second(WaitResult::Lagged(n)) => {
                // a slow client (or a busy adapter): tell it, and count
                let events = u32::try_from(n).unwrap_or(u32::MAX);
                bus::count_loss(|l| l.api_missed = l.api_missed.wrapping_add(events));
                warn!("API client {conn} missed {events} events");
                if send(socket, &FromDevice::Missed { events }).await.is_err() {
                    break;
                }
            }
        }
    }
}

/// Carries out a [`Command`]; returns a direct reply, if any.
async fn execute(command: Command) -> Option<FromDevice> {
    match command {
        Command::Reply(reply) => Some(reply),
        Command::Send(request) => {
            LAST_SEND.store(
                (embassy_time::Instant::now().as_secs() as u32).saturating_add(1),
                Ordering::Relaxed,
            );
            let id = request.id;
            bus::REQUESTS
                .try_send(request)
                .err()
                .map(|_| api::queue_full(id))
        }
        Command::SetConfig(update) => match config::update(&update).await {
            Ok(new) => {
                // all clients learn about the change
                bus::publish(None, FromDevice::Config(new));
                None
            }
            Err(error) => Some(api::config_rejected(error)),
        },
        // handled by the session (they change the connection's state)
        Command::Login(_) | Command::LoginChallenge | Command::LoginProof { .. } => None,
    }
}
