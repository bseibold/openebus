//! The bus task: owns the adapter connection, decodes received telegrams,
//! feeds them to the API state and the plugins, and sends requests that come
//! in from the API, so sending works while the daemon keeps collecting.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use ebus_decode::{Definitions, Frame};
use openebus::{Adapter, Event, Request};
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::plugin::{self, TelegramEvent};
use crate::web::state::State;

/// Longest time for one send, including arbitration.
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    /// No adapter connection at the moment.
    NotConnected,
    /// The adapter cannot send (e.g. no own master address configured).
    Unsupported,
    /// No result within the timeout.
    Timeout,
    /// Sending failed on the bus.
    Failed(String),
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConnected => write!(f, "adapter not connected"),
            Self::Unsupported => write!(f, "the adapter cannot send (no own master address?)"),
            Self::Timeout => write!(f, "no result within {SEND_TIMEOUT:?}"),
            Self::Failed(e) => write!(f, "{e}"),
        }
    }
}

pub type SendResult = Result<Option<Vec<u8>>, SendError>;

/// A request to send, with the channel for the result.
pub struct SendCommand {
    pub request: Request,
    pub reply: oneshot::Sender<SendResult>,
}

/// Sends requests through the bus task.
#[derive(Clone)]
pub struct Sender(mpsc::Sender<SendCommand>);

impl Sender {
    pub fn channel() -> (Self, mpsc::Receiver<SendCommand>) {
        let (tx, rx) = mpsc::channel(16);
        (Self(tx), rx)
    }

    /// Sends `request`; returns the slave response for master-slave telegrams.
    pub async fn send(&self, request: Request) -> SendResult {
        let (reply, result) = oneshot::channel();
        self.0
            .send(SendCommand { request, reply })
            .await
            .map_err(|_| SendError::NotConnected)?;
        result.await.unwrap_or(Err(SendError::NotConnected))
    }
}

/// Opens an adapter connection.
pub type Connect = Box<
    dyn Fn() -> futures_util::future::BoxFuture<'static, anyhow::Result<Box<dyn Adapter>>>
        + Send
        + Sync,
>;

/// Where received telegrams go.
pub struct Outputs {
    pub definitions: Arc<Definitions>,
    pub state: Arc<State>,
    pub plugins: broadcast::Sender<plugin::Event>,
}

impl Outputs {
    fn status_changed(&self) {
        let _ = self
            .plugins
            .send(plugin::Event::Status(Arc::new(self.state.status())));
    }

    /// Decodes a telegram and hands it on.
    fn event(&self, event: Event) {
        match event {
            Event::Telegram(telegram) => {
                let frame = Frame {
                    src: telegram.src,
                    dst: telegram.dst,
                    pb: telegram.pb,
                    sb: telegram.sb,
                    data: &telegram.data,
                    response: telegram.response.as_deref(),
                };
                // an unanswered or rejected request carries no values
                let decoded = if telegram.unanswered || telegram.rejected {
                    None
                } else {
                    self.definitions.decode(&frame)
                };
                let event = Event::Telegram(telegram);
                self.state.on_event(&event, decoded.as_ref());
                let Event::Telegram(telegram) = event else {
                    unreachable!()
                };
                // no receiver (no plugin) is fine
                let _ = self
                    .plugins
                    .send(plugin::Event::Telegram(Arc::new(TelegramEvent {
                        telegram,
                        decoded,
                    })));
            }
            Event::Signal(signal) => {
                log::info!("bus signal {}", if signal { "present" } else { "lost" });
                self.state.on_event(&Event::Signal(signal), None);
                self.status_changed();
            }
            Event::BusError { ref error, .. } => {
                log::debug!("bus error: {error}");
                self.state.on_event(&event, None);
            }
            other => self.state.on_event(&other, None),
        }
    }
}

/// Runs forever: connects, reconnects with backoff, collects and sends.
pub async fn run(connect: Connect, outputs: Outputs, mut commands: mpsc::Receiver<SendCommand>) {
    let mut backoff = Duration::from_secs(1);
    loop {
        match connect().await {
            Ok(mut adapter) => {
                log::info!("connected: {}", adapter.describe());
                outputs.state.set_connected(Some(adapter.describe()));
                outputs.status_changed();
                let since = std::time::Instant::now();
                let error = serve(&mut *adapter, &outputs, &mut commands).await;
                outputs.state.set_connected(None);
                outputs.status_changed();
                log::warn!("adapter: {error}");
                if since.elapsed() > Duration::from_secs(60) {
                    backoff = Duration::from_secs(1);
                }
            }
            Err(e) => log::warn!("connecting to adapter: {e:#}"),
        }
        // refuse requests while waiting to reconnect
        let wait = tokio::time::sleep(backoff);
        tokio::pin!(wait);
        loop {
            tokio::select! {
                _ = &mut wait => break,
                Some(cmd) = commands.recv() => {
                    let _ = cmd.reply.send(Err(SendError::NotConnected));
                }
            }
        }
        backoff = (backoff * 2).min(Duration::from_secs(60));
    }
}

/// Handles one connection until it fails.
async fn serve(
    adapter: &mut dyn Adapter,
    outputs: &Outputs,
    commands: &mut mpsc::Receiver<SendCommand>,
) -> openebus::Error {
    loop {
        tokio::select! {
            // the adapters' next_event only awaits reading, so it can be
            // cancelled for a send without losing data
            event = adapter.next_event() => match event {
                Ok(event) => outputs.event(event),
                Err(e) => return e,
            },
            Some(cmd) = commands.recv() => {
                log::info!(
                    "sending {:02x} {:02x}{:02x} {:02x?}",
                    cmd.request.dst, cmd.request.pb, cmd.request.sb, cmd.request.data.as_slice()
                );
                let result = match tokio::time::timeout(SEND_TIMEOUT, adapter.send(cmd.request)).await {
                    Ok(Ok(response)) => Ok(response),
                    Ok(Err(openebus::Error::Unsupported)) => Err(SendError::Unsupported),
                    Ok(Err(e)) => Err(SendError::Failed(e.to_string())),
                    Err(_) => Err(SendError::Timeout),
                };
                if let Err(e) = &result {
                    log::warn!("sending failed: {e}");
                }
                let _ = cmd.reply.send(result);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use openebus::{BoxFuture, Error, Telegram};
    use std::sync::Mutex;
    use std::time::SystemTime;

    /// Reports a telegram every 5 ms; answers sends with `01 02`.
    struct FakeAdapter {
        sent: Arc<Mutex<Vec<Request>>>,
    }

    impl Adapter for FakeAdapter {
        fn describe(&self) -> String {
            "fake".into()
        }

        fn next_event(&mut self) -> BoxFuture<'_, Result<Event, Error>> {
            Box::pin(async {
                tokio::time::sleep(Duration::from_millis(5)).await;
                Ok(Event::Telegram(Telegram {
                    time: SystemTime::now(),
                    src: 0x30,
                    dst: 0xfe,
                    pb: 0x07,
                    sb: 0x00,
                    data: vec![0x00, 0x80],
                    response: None,
                    unanswered: false,
                    rejected: false,
                }))
            })
        }

        fn send(&mut self, request: Request) -> BoxFuture<'_, Result<Option<Vec<u8>>, Error>> {
            Box::pin(async move {
                self.sent.lock().unwrap().push(request);
                Ok(Some(vec![0x01, 0x02]))
            })
        }
    }

    #[tokio::test]
    async fn sends_while_collecting() {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let fake_sent = sent.clone();
        let connect: Connect = Box::new(move || {
            let sent = fake_sent.clone();
            Box::pin(async move { Ok(Box::new(FakeAdapter { sent }) as Box<dyn Adapter>) })
        });
        let state = Arc::new(State::new(1000));
        let (plugins, mut events) = broadcast::channel(10_000);
        let outputs = Outputs {
            definitions: Arc::new(Definitions::from_toml("").unwrap()),
            state: state.clone(),
            plugins,
        };
        let (sender, commands) = Sender::channel();
        let task = tokio::spawn(run(connect, outputs, commands));
        tokio::time::sleep(Duration::from_millis(50)).await;
        let before = state.status().telegrams;
        assert!(before > 0);
        let request = Request::new(0x08, 0x07, 0x04, &[]).unwrap();
        assert_eq!(sender.send(request).await, Ok(Some(vec![0x01, 0x02])));
        assert_eq!(*sent.lock().unwrap(), [request]);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(state.status().telegrams > before, "still collecting");
        assert!(state.status().connected);
        task.abort();
        // plugins got the connection status, then the telegrams
        assert!(matches!(events.try_recv(), Ok(plugin::Event::Status(s)) if s.connected));
        assert!(matches!(events.try_recv(), Ok(plugin::Event::Telegram(_))));
    }

    #[tokio::test]
    async fn refuses_while_disconnected() {
        let connect: Connect = Box::new(|| Box::pin(async { Err(anyhow::anyhow!("unreachable")) }));
        let outputs = Outputs {
            definitions: Arc::new(Definitions::from_toml("").unwrap()),
            state: Arc::new(State::new(10)),
            plugins: broadcast::channel(16).0,
        };
        let (sender, commands) = Sender::channel();
        let task = tokio::spawn(run(connect, outputs, commands));
        let request = Request::new(0x08, 0x07, 0x04, &[]).unwrap();
        assert_eq!(sender.send(request).await, Err(SendError::NotConnected));
        task.abort();
    }
}
