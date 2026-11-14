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

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use openebus_api::{FromDevice, PROTOCOL_VERSION, ResultMsg, TelegramMsg, ToDevice};
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;

pub use ebus_protocol::{Request, RequestError};
pub use openebus_api::{Byte, Config, ConfigUpdate, ErrorCode};

/// How long to wait for the device's greeting after connecting.
const HELLO_TIMEOUT: Duration = Duration::from_secs(5);
/// How long to wait for a reply from the device.
const REPLY_TIMEOUT: Duration = Duration::from_secs(15);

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
}

/// About the connected device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    pub protocol: u32,
    pub firmware: String,
    pub board: String,
}

/// A telegram seen on the bus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Telegram {
    /// Milliseconds since device start.
    pub ts: u64,
    pub src: u8,
    pub dst: u8,
    pub pb: u8,
    pub sb: u8,
    pub data: Vec<u8>,
    /// Slave response (master-slave telegrams only).
    pub response: Option<Vec<u8>>,
}

impl From<TelegramMsg> for Telegram {
    fn from(t: TelegramMsg) -> Self {
        Self {
            ts: t.ts,
            src: t.src.0,
            dst: t.dst.0,
            pb: t.pb.0,
            sb: t.sb.0,
            data: t.data.0,
            response: t.response.map(|r| r.0),
        }
    }
}

/// Hex format `QQZZPBSBNNDD.. / NNDD..`.
impl fmt::Display for Telegram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let hex = |f: &mut fmt::Formatter<'_>, bytes: &[u8]| {
            bytes.iter().try_for_each(|b| write!(f, "{b:02x}"))
        };
        hex(
            f,
            &[self.src, self.dst, self.pb, self.sb, self.data.len() as u8],
        )?;
        hex(f, &self.data)?;
        if let Some(response) = &self.response {
            write!(f, " / ")?;
            hex(f, &[response.len() as u8])?;
            hex(f, response)?;
        }
        Ok(())
    }
}

/// Everything the device reports besides replies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Telegram(Telegram),
    /// Bytes on the bus that did not form a valid telegram.
    BusError {
        ts: u64,
        error: String,
    },
    /// Bus signal present or lost.
    Signal(bool),
    /// Settings changed (by any client).
    Config(Config),
    /// The connection to the device ended.
    Disconnected,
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
    next_id: AtomicU32,
    initial_config: Config,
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
        } = hello
        else {
            return Err(Error::Protocol(format!("expected hello, got {hello:?}")));
        };
        if protocol != PROTOCOL_VERSION {
            return Err(Error::Version(protocol));
        }

        let pending: Pending = Arc::default();
        let (events, _) = broadcast::channel(256);
        let (replies, _) = broadcast::channel(16);
        let (outgoing, mut outgoing_rx) = mpsc::channel::<ToDevice>(16);

        tokio::spawn(async move {
            while let Some(msg) = outgoing_rx.recv().await {
                let Ok(text) = serde_json::to_string(&msg) else {
                    continue;
                };
                if sink.send(Message::text(text)).await.is_err() {
                    break;
                }
            }
            let _ = sink.close().await;
        });

        let reader = Reader {
            pending: pending.clone(),
            events: events.clone(),
            replies: replies.clone(),
        };
        tokio::spawn(async move {
            while let Some(Ok(message)) = stream.next().await {
                match message {
                    Message::Text(text) => match parse(text.as_str()) {
                        Ok(msg) => reader.dispatch(msg),
                        Err(_) => continue,
                    },
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            reader.disconnected();
        });

        Ok(Self {
            info: DeviceInfo {
                protocol,
                firmware,
                board,
            },
            outgoing,
            pending,
            events,
            replies,
            next_id: AtomicU32::new(1),
            initial_config: config,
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

    /// All events from now on. A receiver that falls behind by more than 256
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

fn parse(text: &str) -> Result<FromDevice, Error> {
    serde_json::from_str(text).map_err(|e| Error::Protocol(format!("{e}: {text}")))
}

struct Reader {
    pending: Pending,
    events: broadcast::Sender<Event>,
    replies: broadcast::Sender<Result<Config, ErrorCode>>,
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
                let _ = self.events.send(Event::Telegram(t.into()));
            }
            FromDevice::BusError { ts, error } => {
                let _ = self.events.send(Event::BusError { ts, error });
            }
            FromDevice::Status { signal } => {
                let _ = self.events.send(Event::Signal(signal));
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
