//! The WebSocket API (`GET /ws`): framing and connection handling.
//! Message logic: `openebus_device::api`.

use alloc::vec;
use core::sync::atomic::{AtomicU32, Ordering};

use edge_ws::FrameType;
use embassy_futures::select::{Either, select};
use embassy_net::tcp::TcpSocket;
use embedded_io_async::Write;
use log::{info, warn};
use openebus_api::FromDevice;
use openebus_device::api::{self, Command};
use openebus_device::http::ws_handshake_response;

use crate::{board, bus, config};

/// Max size of a received message.
const MAX_MESSAGE: usize = 512;

static NEXT_CONN: AtomicU32 = AtomicU32::new(1);

fn next_conn() -> u32 {
    // load + store: no atomic read-modify-write on this target; a rare
    // duplicate id (two workers accepting at once) only misroutes a result
    let id = NEXT_CONN.load(Ordering::Relaxed);
    NEXT_CONN.store(id.wrapping_add(1).max(1), Ordering::Relaxed);
    id
}

async fn send(socket: &mut TcpSocket<'_>, msg: &FromDevice) -> Result<(), ()> {
    let text = serde_json::to_string(msg).map_err(|_| ())?;
    edge_ws::io::send(&mut *socket, FrameType::Text(false), None, text.as_bytes())
        .await
        .map_err(|_| ())
}

/// Completes the upgrade and serves the connection until it closes.
pub async fn session(socket: &mut TcpSocket<'_>, key: &str) {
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
    info!(
        "API client {conn} connected: {:?}",
        socket.remote_endpoint()
    );

    let hello = api::hello(env!("CARGO_PKG_VERSION"), board::NAME, config::get());
    if send(socket, &hello).await.is_err() {
        return;
    }

    let mut buf = vec![0u8; MAX_MESSAGE];
    loop {
        // wait without consuming bytes, so a frame is never read half
        match select(socket.wait_read_ready(), events.next_message_pure()).await {
            Either::First(()) => {
                let (frame, len) = match edge_ws::io::recv(&mut *socket, &mut buf).await {
                    Ok(frame) => frame,
                    Err(_) => break,
                };
                let reply = match frame {
                    FrameType::Text(false) => {
                        execute(api::handle_message(&buf[..len], conn, &config::get())).await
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
            Either::Second(event) => {
                if event.to.is_none_or(|to| to == conn) && send(socket, &event.msg).await.is_err() {
                    break;
                }
            }
        }
    }
    info!("API client {conn} disconnected");
}

/// Carries out a [`Command`]; returns a direct reply, if any.
async fn execute(command: Command) -> Option<FromDevice> {
    match command {
        Command::Reply(reply) => Some(reply),
        Command::Send(request) => {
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
    }
}
