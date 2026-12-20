//! Host simulator of the openebus adapter: the firmware's HTTP server
//! (`openebus_device::server`) and its settings, login and owner keys on a
//! TCP port, backed by an in-memory "flash". See [`Sim`] for what is real.
//!
//! The device state is not `Send`, so the simulator runs on a thread of its
//! own (a current-thread tokio runtime with a `LocalSet`); the [`Handle`]
//! talks to it over a channel and stops it when dropped.
//!
//! A reboot (`POST /api/reboot`, `restart()`): the supervisor stops
//! accepting, drops every connection, builds new `Settings`/`Login`/`Store`
//! instances and loads them from the same storage (sessions are gone, stored
//! values stay), then serves again on the same listener. [`Handle::restarts`]
//! counts the reboots that are complete. An installed firmware update is
//! the image of the boot after that.

mod bus;
mod conn;
mod hal;
pub mod image;
mod logbuf;
mod net;
mod sim;
pub mod ui;

use std::io;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use openebus_device::hal::mem::{Mem, MemSlot};
use openebus_device::server;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio::task::JoinSet;

pub use bus::SimBus;
pub use conn::SimConn;
pub use hal::SimHal;
pub use logbuf::install as install_logger;
pub use net::SimNet;
pub use sim::{Sim, SimConfirm};

/// What the simulator is started with.
#[derive(Debug, Clone)]
pub struct Options {
    /// Directory of a built web interface (`firmware-ui/dist`).
    pub ui: Option<PathBuf>,
    /// The simulated owner presses the button by itself: at once for a
    /// confirmation (a new owner key), shortly after the request for a
    /// button login. Otherwise only [`Handle::press_button`] presses.
    pub auto_button: bool,
    /// The time between two telegrams of the simulated bus (the replay of
    /// `openebus_device::replay`); `None`: no telegrams.
    pub replay_interval: Option<Duration>,
    /// Key ids (`openebus image key-id`) trusted for device definitions
    /// besides the owner keys. The simulator has no compiled-in keys; a
    /// test that signs definitions puts its key here. Uploads need no
    /// signature; downloaded definitions must be signed by one of these.
    pub definitions_keys: Vec<[u8; 32]>,
    /// Key ids trusted for firmware images, as the keys compiled into the
    /// firmware (the fixtures of `openebus-image` in a test). Downloaded
    /// updates must be signed by one of these or an owner key.
    pub firmware_keys: Vec<[u8; 32]>,
    /// The update server (`http://host[:port][/path]`; TLS is not
    /// simulated) the adapter uses unless its settings name another;
    /// `None`: no default server.
    pub update_server: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            ui: None,
            auto_button: false,
            replay_interval: Some(Duration::from_millis(openebus_device::replay::INTERVAL_MS)),
            definitions_keys: Vec::new(),
            firmware_keys: Vec::new(),
            update_server: None,
        }
    }
}

enum Command {
    Press,
    Shutdown,
}

/// A running simulator; stops when dropped.
pub struct Handle {
    addr: SocketAddr,
    commands: mpsc::UnboundedSender<Command>,
    restarts: Arc<AtomicUsize>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Sim {
    /// Starts a simulated adapter on `addr` (port 0: any) with the default
    /// [`Options`].
    pub fn start(addr: SocketAddr) -> io::Result<Handle> {
        Self::start_with(addr, Options::default())
    }

    /// Starts a simulated adapter on `addr`; it serves once this returns.
    pub fn start_with(addr: SocketAddr, options: Options) -> io::Result<Handle> {
        logbuf::ensure();
        let files = match &options.ui {
            Some(dir) => ui::load(dir)?,
            None => ui::Files::new(),
        };
        let listener = std::net::TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let (commands, receiver) = mpsc::unbounded_channel();
        let restarts = Arc::new(AtomicUsize::new(0));
        let thread = {
            let restarts = restarts.clone();
            let auto_button = options.auto_button;
            let replay_interval = options.replay_interval;
            // trusted for the life of the process (the store wants 'static)
            let keys: &'static [[u8; 32]] = Box::leak(options.definitions_keys.into_boxed_slice());
            let names: &'static [&'static str] = Box::leak(
                (0..options.firmware_keys.len())
                    .map(|i| &*Box::leak(format!("key {}", i + 1).into_boxed_str()))
                    .collect::<Vec<&'static str>>()
                    .into_boxed_slice(),
            );
            let firmware_keys: &'static [[u8; 32]] =
                Box::leak(options.firmware_keys.into_boxed_slice());
            let update_server: &'static str =
                Box::leak(options.update_server.unwrap_or_default().into_boxed_str());
            std::thread::Builder::new()
                .name("openebus-sim".into())
                .spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("tokio runtime");
                    let local = tokio::task::LocalSet::new();
                    local.block_on(&runtime, async move {
                        let listener = TcpListener::from_std(listener).expect("listener");
                        supervise(
                            listener,
                            Fixed {
                                files,
                                auto_button,
                                firmware_keys,
                                key_names: names,
                                definitions_keys: keys,
                                update_server,
                            },
                            replay_interval,
                            receiver,
                            restarts,
                        )
                        .await;
                    });
                })?
        };
        Ok(Handle {
            addr,
            commands,
            restarts,
            thread: Some(thread),
        })
    }
}

impl Handle {
    /// The address served on.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// `http://127.0.0.1:port`.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// A short press of the simulated button: confirms what waits for it
    /// (a new owner key), else a pending button login.
    pub fn press_button(&self) {
        let _ = self.commands.send(Command::Press);
    }

    /// Completed reboots: the new boot is loaded and serving.
    pub fn restarts(&self) -> usize {
        self.restarts.load(Ordering::SeqCst)
    }

    /// Waits until [`Self::restarts`] is at least `n`; `false` after 10 s.
    pub fn wait_restarts(&self, n: usize) -> bool {
        let end = Instant::now() + Duration::from_secs(10);
        while self.restarts() < n {
            if Instant::now() > end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What does not change over reboots, besides the storage.
struct Fixed {
    files: ui::Files,
    auto_button: bool,
    firmware_keys: &'static [[u8; 32]],
    key_names: &'static [&'static str],
    definitions_keys: &'static [[u8; 32]],
    update_server: &'static str,
}

/// Boots, serves, reboots on request, until shut down. The storage (`Mem`)
/// and the update slot live as long as the simulated adapter; an image
/// installed into the slot is what the next boot runs.
async fn supervise(
    listener: TcpListener,
    fixed: Fixed,
    replay_interval: Option<Duration>,
    mut commands: mpsc::UnboundedReceiver<Command>,
    restarts: Arc<AtomicUsize>,
) {
    let files = Rc::new(fixed.files);
    let mem = Rc::new(Mem::new());
    let slot = MemSlot::new(image::SLOT_SIZE);
    let mut running = Rc::new(image::initial());
    let mut installed = false;
    let mut boots = 0;
    loop {
        // the image an update activated is what runs now
        if let Some(new) = slot.take_activated() {
            running = Rc::new(new);
            installed = true;
        }
        let hal = SimHal::new(mem.clone());
        let boot = hal.boot();
        let sim = Sim::boot(
            hal,
            sim::Boot {
                files: files.clone(),
                auto_button: fixed.auto_button,
                firmware_keys: fixed.firmware_keys,
                key_names: fixed.key_names,
                definitions_keys: fixed.definitions_keys,
                update_server: fixed.update_server,
                slot: slot.clone(),
                image: running.clone(),
                installed,
            },
        )
        .await;
        if boots > 0 {
            restarts.fetch_add(1, Ordering::SeqCst);
        }
        boots += 1;
        let mut tasks = JoinSet::new();
        tasks.spawn_local(sim.clone().update_task());
        tasks.spawn_local(sim.clone().mqtt_task());
        tasks.spawn_local(sim.clone().driver());
        if let Some(interval) = replay_interval {
            tasks.spawn_local(sim.clone().replay(interval));
        }
        loop {
            tokio::select! {
                biased;
                () = sim.0.restart.notified() => break,
                command = commands.recv() => match command {
                    Some(Command::Press) => sim.0.press(),
                    Some(Command::Shutdown) | None => {
                        tasks.shutdown().await;
                        return;
                    }
                },
                accepted = listener.accept() => {
                    let Ok((stream, _)) = accepted else { continue };
                    let sim = sim.clone();
                    tasks.spawn_local(async move {
                        let mut conn = SimConn::new(stream, boot);
                        let device = sim.device();
                        server::handle(&mut conn, &device).await;
                        server::Connection::close(&mut conn).await;
                    });
                }
            }
        }
        // the answer to the request that rebooted is on its way; give the
        // client a moment, then everything goes
        tokio::time::sleep(Duration::from_millis(50)).await;
        tasks.shutdown().await;
        log::info!("simulator: rebooting");
    }
}
