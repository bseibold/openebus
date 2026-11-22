//! Plugins: what happens with the decoded data besides the web UI, e.g.
//! storing it in InfluxDB or publishing it via MQTT.
//!
//! The bus task decodes every telegram once and hands it to all plugins
//! through one broadcast channel. Each plugin runs in its own task and gets
//! the events in order, one call at a time. A plugin that falls behind by
//! more than the queue size loses the oldest events; they are counted as
//! dropped and shown with the plugin's status.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use ebus_decode::{Decoded, Definitions};
use futures_util::future::BoxFuture;
use openebus::Telegram;
use serde::Serialize;
use tokio::sync::{broadcast, oneshot};
use tokio::task::JoinHandle;
use utoipa::ToSchema;

use crate::web::state::{State, Status};

/// Longest time for [`Plugin::start`].
pub const START_TIMEOUT: Duration = Duration::from_secs(30);
/// Longest time for [`Plugin::stop`].
pub const STOP_TIMEOUT: Duration = Duration::from_secs(15);

/// A telegram with its decoding.
#[derive(Debug)]
pub struct TelegramEvent {
    pub telegram: Telegram,
    pub decoded: Option<Decoded>,
}

/// What plugins receive.
#[derive(Debug, Clone)]
pub enum Event {
    /// A telegram, decoded if a definition matches.
    Telegram(Arc<TelegramEvent>),
    /// The adapter connection or the bus signal changed.
    Status(Arc<Status>),
}

/// A plugin. Calls never overlap; `on_event` gets the events in order.
pub trait Plugin: Send {
    /// Opens connections, starts background tasks. An error marks the plugin
    /// as failed; the daemon keeps running.
    fn start<'a>(&'a mut self, ctx: &'a Context) -> BoxFuture<'a, Result<()>>;

    /// One event. An error is logged and shown with the plugin's status; the
    /// plugin keeps receiving events.
    fn on_event<'a>(&'a mut self, event: &'a Event) -> BoxFuture<'a, Result<()>>;

    /// Finishes (e.g. writes what is still buffered) at shutdown.
    fn stop(&mut self) -> BoxFuture<'_, ()>;
}

/// Life cycle state of a plugin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PluginState {
    Starting,
    Running,
    Failed,
    Stopped,
}

/// A plugin as shown in the API.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct PluginInfo {
    /// Name in the configuration (`id`, default: the plugin name).
    pub id: String,
    /// Which plugin.
    pub name: String,
    pub state: PluginState,
    /// What the plugin reports about itself (e.g. connection state).
    pub status: Option<String>,
    /// Last error.
    pub error: Option<String>,
    /// Events handled.
    pub events: u64,
    /// Events lost because the plugin fell behind.
    pub dropped: u64,
}

/// What a plugin can use.
#[derive(Clone)]
pub struct Context {
    pub id: String,
    pub definitions: Arc<Definitions>,
    /// Latest values and adapter status (read only).
    pub state: Arc<State>,
    /// Sends telegrams through the bus task; answers also arrive as events.
    pub sender: crate::bus::Sender,
    info: Arc<Mutex<PluginInfo>>,
}

impl Context {
    /// Sets the free text shown with the plugin.
    pub fn set_status(&self, text: impl Into<String>) {
        self.info().status = Some(text.into());
    }

    fn info(&self) -> std::sync::MutexGuard<'_, PluginInfo> {
        self.info.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The plugins' state, shared with the API.
#[derive(Default)]
pub struct Registry(Mutex<Vec<Arc<Mutex<PluginInfo>>>>);

impl Registry {
    pub fn list(&self) -> Vec<PluginInfo> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .map(|i| i.lock().unwrap_or_else(|e| e.into_inner()).clone())
            .collect()
    }
}

struct Running {
    id: String,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

/// Runs the plugins.
pub struct Host {
    events: broadcast::Sender<Event>,
    definitions: Arc<Definitions>,
    state: Arc<State>,
    sender: crate::bus::Sender,
    registry: Arc<Registry>,
    running: Vec<Running>,
}

impl Host {
    /// `queue`: events kept per plugin before the oldest are dropped.
    pub fn new(
        queue: usize,
        definitions: Arc<Definitions>,
        state: Arc<State>,
        sender: crate::bus::Sender,
    ) -> Self {
        Self {
            events: broadcast::channel(queue.max(16)).0,
            definitions,
            state,
            sender,
            registry: Arc::default(),
            running: Vec::new(),
        }
    }

    /// Where the bus task sends the events.
    pub fn sender(&self) -> broadcast::Sender<Event> {
        self.events.clone()
    }

    pub fn registry(&self) -> Arc<Registry> {
        self.registry.clone()
    }

    /// Starts `plugin` in its own task.
    pub fn add(&mut self, id: &str, name: &str, plugin: Box<dyn Plugin>) {
        let info = Arc::new(Mutex::new(PluginInfo {
            id: id.into(),
            name: name.into(),
            state: PluginState::Starting,
            status: None,
            error: None,
            events: 0,
            dropped: 0,
        }));
        self.registry
            .0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(info.clone());
        let ctx = Context {
            id: id.into(),
            definitions: self.definitions.clone(),
            state: self.state.clone(),
            sender: self.sender.clone(),
            info,
        };
        let (stop, stopped) = oneshot::channel();
        // subscribe now, so that events during the start are kept
        let task = tokio::spawn(drive(plugin, ctx, self.events.subscribe(), stopped));
        self.running.push(Running {
            id: id.into(),
            stop,
            task,
        });
    }

    /// Lets every plugin handle what is queued, then stops them.
    pub async fn shutdown(self) {
        for r in self.running {
            let _ = r.stop.send(());
            if tokio::time::timeout(STOP_TIMEOUT * 2, r.task)
                .await
                .is_err()
            {
                log::warn!("plugin {}: did not stop in time", r.id);
            }
        }
    }
}

async fn handle(plugin: &mut dyn Plugin, ctx: &Context, event: &Event) {
    let result = plugin.on_event(event).await;
    let mut info = ctx.info();
    info.events += 1;
    if let Err(e) = result {
        let text = format!("{e:#}");
        if info.error.as_deref() != Some(&text) {
            log::warn!("plugin {}: {text}", ctx.id);
        }
        info.error = Some(text);
    }
}

fn lost(ctx: &Context, n: u64) {
    let mut info = ctx.info();
    let before = info.dropped;
    info.dropped += n;
    // log at 1, 2, 4, 8, ... dropped events
    if (before + 1).next_power_of_two() <= info.dropped {
        log::warn!(
            "plugin {}: {} event(s) dropped, it cannot keep up",
            ctx.id,
            info.dropped
        );
    }
}

async fn drive(
    mut plugin: Box<dyn Plugin>,
    ctx: Context,
    mut events: broadcast::Receiver<Event>,
    mut stop: oneshot::Receiver<()>,
) {
    use broadcast::error::{RecvError, TryRecvError};

    let set_state = |state| ctx.info().state = state;
    match tokio::time::timeout(START_TIMEOUT, plugin.start(&ctx)).await {
        Ok(Ok(())) => {
            log::info!("plugin {}: started", ctx.id);
            set_state(PluginState::Running);
        }
        Ok(Err(e)) => {
            log::error!("plugin {}: start failed: {e:#}", ctx.id);
            ctx.info().error = Some(format!("{e:#}"));
            set_state(PluginState::Failed);
            return;
        }
        Err(_) => {
            log::error!("plugin {}: start timed out", ctx.id);
            ctx.info().error = Some("start timed out".into());
            set_state(PluginState::Failed);
            return;
        }
    }
    loop {
        tokio::select! {
            biased;
            _ = &mut stop => break,
            event = events.recv() => match event {
                Ok(event) => handle(&mut *plugin, &ctx, &event).await,
                Err(RecvError::Lagged(n)) => lost(&ctx, n),
                Err(RecvError::Closed) => break,
            },
        }
    }
    // what is queued still counts
    loop {
        match events.try_recv() {
            Ok(event) => handle(&mut *plugin, &ctx, &event).await,
            Err(TryRecvError::Lagged(n)) => lost(&ctx, n),
            Err(_) => break,
        }
    }
    if tokio::time::timeout(STOP_TIMEOUT, plugin.stop())
        .await
        .is_err()
    {
        log::warn!("plugin {}: stop timed out", ctx.id);
    }
    set_state(PluginState::Stopped);
    log::info!("plugin {}: stopped", ctx.id);
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::time::SystemTime;

    /// Records what it gets; can be slowed down.
    pub struct Recorder {
        pub seen: Arc<Mutex<Vec<u8>>>,
        pub delay: Duration,
        pub fail_start: bool,
        pub stopped: Arc<Mutex<bool>>,
    }

    impl Plugin for Recorder {
        fn start<'a>(&'a mut self, ctx: &'a Context) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move {
                ctx.set_status("ready");
                if self.fail_start {
                    anyhow::bail!("no broker");
                }
                Ok(())
            })
        }

        fn on_event<'a>(&'a mut self, event: &'a Event) -> BoxFuture<'a, Result<()>> {
            Box::pin(async move {
                tokio::time::sleep(self.delay).await;
                if let Event::Telegram(t) = event {
                    self.seen.lock().unwrap().push(t.telegram.data[0]);
                    if t.telegram.data[0] == 0xee {
                        anyhow::bail!("bad value");
                    }
                }
                Ok(())
            })
        }

        fn stop(&mut self) -> BoxFuture<'_, ()> {
            Box::pin(async move {
                *self.stopped.lock().unwrap() = true;
            })
        }
    }

    pub fn telegram(byte: u8) -> Event {
        Event::Telegram(Arc::new(TelegramEvent {
            telegram: Telegram {
                time: SystemTime::now(),
                src: 0x30,
                dst: 0xfe,
                pb: 0x07,
                sb: 0x00,
                data: vec![byte],
                response: None,
                unanswered: false,
                rejected: false,
            },
            decoded: None,
        }))
    }

    type Shared<T> = Arc<Mutex<T>>;

    fn recorder(delay: Duration, fail_start: bool) -> (Recorder, Shared<Vec<u8>>, Shared<bool>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stopped = Arc::new(Mutex::new(false));
        (
            Recorder {
                seen: seen.clone(),
                delay,
                fail_start,
                stopped: stopped.clone(),
            },
            seen,
            stopped,
        )
    }

    fn host(queue: usize) -> Host {
        Host::new(
            queue,
            Arc::new(Definitions::from_toml("").unwrap()),
            Arc::new(State::new(10)),
            crate::bus::Sender::channel().0,
        )
    }

    #[tokio::test]
    async fn delivers_in_order_and_drains_at_shutdown() {
        let mut host = host(100);
        let (plugin, seen, stopped) = recorder(Duration::ZERO, false);
        host.add("rec", "recorder", Box::new(plugin));
        let tx = host.sender();
        for b in [1, 2, 0xee, 3] {
            tx.send(telegram(b)).unwrap();
        }
        let registry = host.registry();
        host.shutdown().await;
        assert_eq!(*seen.lock().unwrap(), [1, 2, 0xee, 3]);
        assert!(*stopped.lock().unwrap());
        let info = &registry.list()[0];
        assert_eq!(info.state, PluginState::Stopped);
        assert_eq!(info.events, 4);
        assert_eq!(info.error.as_deref(), Some("bad value"));
        assert_eq!(info.status.as_deref(), Some("ready"));
    }

    #[tokio::test]
    async fn slow_plugin_loses_the_oldest() {
        let mut host = host(16);
        let (plugin, seen, _) = recorder(Duration::from_millis(20), false);
        host.add("slow", "recorder", Box::new(plugin));
        tokio::time::sleep(Duration::from_millis(10)).await;
        let tx = host.sender();
        for b in 0..100u8 {
            tx.send(telegram(b)).unwrap();
        }
        let registry = host.registry();
        host.shutdown().await;
        let info = &registry.list()[0];
        assert!(info.dropped > 0);
        assert_eq!(info.dropped + info.events, 100);
        let seen = seen.lock().unwrap();
        assert_eq!(*seen.last().unwrap(), 99, "the newest are kept");
    }

    #[tokio::test]
    async fn failed_start() {
        let mut host = host(16);
        let (plugin, seen, stopped) = recorder(Duration::ZERO, true);
        host.add("broken", "recorder", Box::new(plugin));
        tokio::time::sleep(Duration::from_millis(10)).await;
        let _ = host.sender().send(telegram(1));
        let registry = host.registry();
        host.shutdown().await;
        let info = &registry.list()[0];
        assert_eq!(info.state, PluginState::Failed);
        assert_eq!(info.error.as_deref(), Some("no broker"));
        assert!(seen.lock().unwrap().is_empty());
        assert!(!*stopped.lock().unwrap());
    }
}
