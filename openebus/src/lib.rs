//! Client for openebus adapters.
//!
//! ```no_run
//! # async fn example() -> Result<(), openebus::Error> {
//! use openebus::{Client, Request};
//!
//! let client = Client::connect("ws://openebus-a1b2c3/ws").await?;
//! println!("connected to {} ({})", client.info().board, client.info().firmware);
//!
//! // identification (spec Prot_7 §3.3.5) of the device at address 08
//! let response = client.send(Request::new(0x08, 0x07, 0x04, &[])?).await?;
//! println!("{response:02x?}");
//!
//! let mut telegrams = client.telegrams();
//! while let Some(telegram) = telegrams.recv().await {
//!     println!("{telegram}");
//! }
//! # Ok(())
//! # }
//! ```

mod adapter;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use futures_util::{SinkExt, StreamExt};
use openebus_api::{FromDevice, PROTOCOL_VERSION, ResultMsg, TelegramMsg, ToDevice};

pub use adapter::{Adapter, BoxFuture, Event, RawDecoder, Telegram};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

pub use ebus_protocol::{Request, RequestError};
pub use openebus_api::{Byte, Config, ConfigUpdate, ErrorCode};

/// How long to wait for the device's greeting after connecting.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// How long to wait for a reply from the device.
const REPLY_TIMEOUT: Duration = Duration::from_secs(15);
/// A ping goes to the device this often; it answers with a pong.
const PING_INTERVAL: Duration = Duration::from_secs(10);
/// Without any message for this long, the connection counts as dead (a
/// device that restarts or loses its network sends no close).
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Errors of the client.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("WebSocket: {0}")]
    WebSocket(#[from] tokio_tungstenite::tungstenite::Error),
    #[error("connection closed")]
    Closed,
    #[error("no reply from the device")]
    Timeout,
    #[error("unexpected message from the device: {0}")]
    Protocol(String),
    #[error("device protocol version {0} is not supported (expected {PROTOCOL_VERSION})")]
    Version(u32),
    #[error("device: {0}")]
    Device(ErrorCode),
    #[error("invalid request: {0}")]
    Request(#[from] RequestError),
    #[error("not supported by this adapter")]
    Unsupported,
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    /// Errors of other [`Adapter`] implementations.
    #[error("{0}")]
    Other(String),
}

/// About the connected device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub protocol: u32,
    pub firmware: String,
    pub board: String,
    /// The device has a password: call [`Client::login`] before sending or
    /// changing settings.
    pub login_required: bool,
}

type Pending = Arc<Mutex<HashMap<u32, oneshot::Sender<ResultMsg>>>>;

/// A connection to an openebus device.
pub struct Client {
    info: DeviceInfo,
    outgoing: mpsc::Sender<ToDevice>,
    pending: Pending,
    events: broadcast::Sender<Event>,
    /// Config replies and errors, for `config`/`set_config`.
    replies: broadcast::Sender<Result<Config, ErrorCode>>,
    /// Login challenges, for `login`.
    challenges: broadcast::Sender<openebus_api::auth::Challenge>,
    next_id: AtomicU32,
    initial_config: Config,
    /// Events for the [`Adapter`] implementation, subscribed before the
    /// reader started so that none is missed.
    adapter_events: broadcast::Receiver<Event>,
}

impl Client {
    /// Connects to `url` (`ws://<device>/ws`) and waits for the device's greeting.
    pub async fn connect(url: &str) -> Result<Self, Error> {
        let (socket, _) = tokio_tungstenite::connect_async(url).await?;
        let (mut sink, mut stream) = socket.split();

        let hello = tokio::time::timeout(HELLO_TIMEOUT, async {
            while let Some(message) = stream.next().await {
                if let Message::Text(text) = message? {
                    return parse(text.as_str());
                }
            }
            Err(Error::Closed)
        })
        .await
        .map_err(|_| Error::Timeout)??;
        let FromDevice::Hello {
            protocol,
            firmware,
            board,
            config,
            login_required,
        } = hello
        else {
            return Err(Error::Protocol(format!("expected hello, got {hello:?}")));
        };
        if protocol != PROTOCOL_VERSION {
            return Err(Error::Version(protocol));
        }

        let pending: Pending = Arc::default();
        let (events, adapter_events) = broadcast::channel(1024);
        let (replies, _) = broadcast::channel(16);
        let (challenges, _) = broadcast::channel(4);
        let (outgoing, mut outgoing_rx) = mpsc::channel::<ToDevice>(16);

        // set once this side starts closing (the client is dropped), so the
        // device's answering close is not reported as a lost connection
        let closing = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let writer_closing = closing.clone();
        tokio::spawn(async move {
            let mut ping = tokio::time::interval_at(
                tokio::time::Instant::now() + PING_INTERVAL,
                PING_INTERVAL,
            );
            ping.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                let message = tokio::select! {
                    msg = outgoing_rx.recv() => match msg {
                        Some(msg) => match serde_json::to_string(&msg) {
                            Ok(text) => Message::text(text),
                            Err(_) => continue,
                        },
                        None => {
                            // the client was dropped: this side closes
                            writer_closing.store(true, std::sync::atomic::Ordering::Relaxed);
                            break;
                        }
                    },
                    _ = ping.tick() => Message::Ping(Vec::new().into()),
                };
                if sink.send(message).await.is_err() {
                    break;
                }
            }
            let _ = sink.close().await;
        });

        let reader = Reader {
            pending: pending.clone(),
            events: events.clone(),
            replies: replies.clone(),
            challenges: challenges.clone(),
        };
        tokio::spawn(async move {
            // any message (also the pong to our ping) shows the connection lives
            let reason = loop {
                match tokio::time::timeout(IDLE_TIMEOUT, stream.next()).await {
                    Err(_) => break format!("no message for {IDLE_TIMEOUT:?}"),
                    Ok(None) => break "connection ended".to_string(),
                    Ok(Some(Err(e))) => break format!("receive error: {e}"),
                    Ok(Some(Ok(Message::Close(frame)))) => {
                        break format!("closed by the device ({frame:?})");
                    }
                    Ok(Some(Ok(Message::Text(text)))) => {
                        if let Ok(msg) = parse(text.as_str()) {
                            reader.dispatch(msg);
                        }
                    }
                    Ok(Some(Ok(_))) => {}
                }
            };
            if closing.load(std::sync::atomic::Ordering::Relaxed) {
                log::info!("openebus connection closed");
            } else {
                log::warn!("openebus connection lost: {reason}");
            }
            reader.disconnected();
        });

        Ok(Self {
            info: DeviceInfo {
                protocol,
                firmware,
                board,
                login_required,
            },
            outgoing,
            pending,
            events,
            replies,
            challenges,
            next_id: AtomicU32::new(1),
            initial_config: config,
            adapter_events,
        })
    }

    /// About the device.
    pub fn info(&self) -> &DeviceInfo {
        &self.info
    }

    /// The settings the device reported when connecting.
    pub fn initial_config(&self) -> Config {
        self.initial_config
    }

    /// Sends `request` from the device's own address. Returns the slave
    /// response for master-slave telegrams, `None` for the others.
    pub async fn send(&self, request: Request) -> Result<Option<Vec<u8>>, Error> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let msg = ToDevice::Send {
            id,
            dst: Byte(request.dst),
            pb: Byte(request.pb),
            sb: Byte(request.sb),
            data: openebus_api::Hex::from(&request.data),
        };
        if self.outgoing.send(msg).await.is_err() {
            self.pending.lock().unwrap().remove(&id);
            return Err(Error::Closed);
        }
        let result = match tokio::time::timeout(REPLY_TIMEOUT, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => return Err(Error::Closed),
            Err(_) => {
                self.pending.lock().unwrap().remove(&id);
                return Err(Error::Timeout);
            }
        };
        match (result.ok, result.error) {
            (true, _) => Ok(result.response.map(|r| r.0)),
            (false, Some(e)) => Err(Error::Device(e)),
            (false, None) => Err(Error::Protocol("failed result without error".into())),
        }
    }

    /// Current settings of the device.
    pub async fn config(&self) -> Result<Config, Error> {
        self.config_request(ToDevice::GetConfig).await
    }

    /// Changes settings; returns the new settings.
    pub async fn set_config(&self, update: ConfigUpdate) -> Result<Config, Error> {
        self.config_request(ToDevice::SetConfig(update)).await
    }

    /// Logs in with the device password, so this connection may send and
    /// change settings; returns the current settings. The password is not
    /// sent: the device's challenge is answered with a proof
    /// (`openebus_api::auth`). A device without challenges (older firmware)
    /// gets the password in plain text.
    pub async fn login(&self, password: &str) -> Result<Config, Error> {
        use openebus_api::auth;
        let mut challenges = self.challenges.subscribe();
        let mut replies = self.replies.subscribe();
        self.outgoing
            .send(ToDevice::LoginChallenge)
            .await
            .map_err(|_| Error::Closed)?;
        let challenge = tokio::time::timeout(REPLY_TIMEOUT, async {
            tokio::select! {
                c = challenges.recv() => c.ok(),
                // an older firmware does not know the message
                _ = replies.recv() => None,
            }
        })
        .await
        .map_err(|_| Error::Timeout)?;
        let Some(challenge) = challenge else {
            log::warn!("the device has no login challenge (older firmware): sending the password");
            return self
                .config_request(ToDevice::Login {
                    password: password.to_string(),
                })
                .await;
        };
        let bad = || Error::Protocol(format!("invalid challenge {challenge:?}"));
        let salt = auth::unhex(&challenge.salt).ok_or_else(bad)?;
        let nonce = auth::unhex(&challenge.nonce).ok_or_else(bad)?;
        let (scheme, iterations, password) =
            (challenge.scheme, challenge.iterations, password.to_string());
        let key =
            tokio::task::spawn_blocking(move || auth::derive(scheme, &password, &salt, iterations))
                .await
                .map_err(|e| Error::Protocol(format!("key derivation: {e}")))?;
        self.config_request(ToDevice::LoginProof {
            nonce: challenge.nonce.clone(),
            proof: auth::hex(&auth::login_proof(&key, &nonce)),
        })
        .await
    }

    async fn config_request(&self, msg: ToDevice) -> Result<Config, Error> {
        let mut replies = self.replies.subscribe();
        self.outgoing.send(msg).await.map_err(|_| Error::Closed)?;
        match tokio::time::timeout(REPLY_TIMEOUT, replies.recv()).await {
            Ok(Ok(Ok(config))) => Ok(config),
            Ok(Ok(Err(e))) => Err(Error::Device(e)),
            Ok(Err(_)) => Err(Error::Closed),
            Err(_) => Err(Error::Timeout),
        }
    }

    /// All events from now on. A receiver that falls behind by more than 1024
    /// events loses the oldest ones (`RecvError::Lagged`).
    pub fn events(&self) -> broadcast::Receiver<Event> {
        self.events.subscribe()
    }

    /// Only the telegrams from now on; ends when the connection closes.
    pub fn telegrams(&self) -> mpsc::Receiver<Telegram> {
        let mut events = self.events.subscribe();
        let (tx, rx) = mpsc::channel(256);
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(Event::Telegram(t)) => {
                        if tx.send(t).await.is_err() {
                            break;
                        }
                    }
                    Ok(Event::Disconnected) | Err(broadcast::error::RecvError::Closed) => break,
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                }
            }
        });
        rx
    }
}

/// Converts a reported telegram. The device's timestamp counts from its
/// start, so the host's clock at reception is used instead.
fn telegram(t: TelegramMsg, time: SystemTime) -> Telegram {
    Telegram {
        time,
        src: t.src.0,
        dst: t.dst.0,
        pb: t.pb.0,
        sb: t.sb.0,
        data: t.data.0,
        response: t.response.map(|r| r.0),
        unanswered: t.unanswered,
        rejected: t.rejected,
    }
}

impl Adapter for Client {
    fn describe(&self) -> String {
        format!(
            "openebus {} (firmware {})",
            self.info.board, self.info.firmware
        )
    }

    fn next_event(&mut self) -> BoxFuture<'_, Result<Event, Error>> {
        Box::pin(async move {
            match self.adapter_events.recv().await {
                Ok(Event::Disconnected) | Err(broadcast::error::RecvError::Closed) => {
                    Err(Error::Closed)
                }
                Ok(event) => Ok(event),
                Err(broadcast::error::RecvError::Lagged(n)) => Ok(Event::BusError {
                    time: SystemTime::now(),
                    error: format!("{n} events lost (receiver too slow)"),
                }),
            }
        })
    }

    fn send(&mut self, request: Request) -> BoxFuture<'_, Result<Option<Vec<u8>>, Error>> {
        Box::pin(Client::send(self, request))
    }
}

fn parse(text: &str) -> Result<FromDevice, Error> {
    serde_json::from_str(text).map_err(|e| Error::Protocol(format!("{e}: {text}")))
}

struct Reader {
    pending: Pending,
    events: broadcast::Sender<Event>,
    replies: broadcast::Sender<Result<Config, ErrorCode>>,
    challenges: broadcast::Sender<openebus_api::auth::Challenge>,
}

impl Reader {
    fn dispatch(&self, msg: FromDevice) {
        match msg {
            FromDevice::Result(result) => {
                if let Some(tx) = self.pending.lock().unwrap().remove(&result.id) {
                    let _ = tx.send(result);
                }
            }
            FromDevice::Config(config) => {
                let _ = self.replies.send(Ok(config));
                let _ = self.events.send(Event::Config(config));
            }
            FromDevice::Error { error, .. } => {
                let _ = self.replies.send(Err(error));
            }
            FromDevice::Telegram(t) => {
                let _ = self
                    .events
                    .send(Event::Telegram(telegram(t, SystemTime::now())));
            }
            FromDevice::BusError { error, raw, .. } => {
                let time = SystemTime::now();
                let error = match raw {
                    Some(raw) => format!("{error}: {raw}"),
                    None => error,
                };
                let _ = self.events.send(Event::BusError { time, error });
            }
            FromDevice::Status { signal } => {
                let _ = self.events.send(Event::Signal(signal));
            }
            FromDevice::Challenge(challenge) => {
                let _ = self.challenges.send(challenge);
            }
            FromDevice::Missed { events } => {
                // telegrams lost for this client; a waiting send runs into
                // its reply timeout if its result was among them
                log::warn!("openebus adapter: {events} messages missed (connection too slow)");
            }
            FromDevice::Hello { .. } => {}
        }
    }

    fn disconnected(&self) {
        // dropping the senders fails all waiting `send` calls with `Closed`
        self.pending.lock().unwrap().clear();
        let _ = self.events.send(Event::Disconnected);
    }
}
