//! The state and the logic of the automatic updates on the HAL: the
//! settings (in the [`Storage`]), the periodic check, the commands of the
//! web interface (check, install, fetch device definitions), the download
//! into the OTA slot and the status. Everything hardware or build specific
//! comes in as a parameter: the [`Config`] (build-time constants), the
//! [`Hal`] and the [`Host`] of each call, and the stores the downloads go
//! to ([`Ctx`]).
//!
//! The firmware keeps one [`Updater`] in a `static` and calls it from the
//! web server and from its update task ([`Updater::run`]); the simulator has
//! one per boot.

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::RefCell;

use critical_section::Mutex;
use embassy_futures::select::{Either, select};
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use log::{info, warn};

use super::client::{self, Error, with_timeout};
use super::{
    Available, Decision, LastResult, MAX_MANIFEST_LEN, Manifest, RunningBuild, ServerUrl, Settings,
    SettingsError, SettingsUpdate, UpdatesStatus, decide, next_check_at, postpone_install,
};
use crate::defs::{self, InstallOutcome};
use crate::hal::{Clock, Hal, Key, Network, Random, StoreError};
use crate::httpclient::Target;
use crate::ota::{OtaParams, OtaSession, OtaSink, Running, SignatureCheck, Source};
use crate::ownerkeys;
use crate::secureboot::SecureBootState;
use crate::server::RequestError;
use crate::values;

/// How long `POST /api/updates/check` waits for the answer (milliseconds).
const CHECK_WAIT_MS: u64 = 45_000;
/// How long `GET /api/library` waits for the server's list of types.
const CATALOG_WAIT_MS: u64 = 30_000;
/// How often missing device definitions are tried again.
const DEFINITIONS_RETRY_SECS: u64 = 15 * 60;
/// The longest definition file accepted from the server.
const MAX_DEFINITION_LEN: u64 = 128 * 1024;

/// What the build decides.
#[derive(Debug, Clone, Copy)]
pub struct Config {
    /// Default server of this build (empty: none).
    pub default_server: &'static str,
    /// Default channel: the build's.
    pub default_channel: &'static str,
    /// The board id, in the server's paths.
    pub board: &'static str,
    /// `User-Agent` of the requests.
    pub user_agent: &'static str,
    /// First check after boot (seconds).
    pub first_check_secs: u64,
    /// Seconds per "hour" of `interval_h` (3600; only smaller for testing).
    pub hour_secs: u64,
}

/// What the updater needs from the device besides the [`Hal`]: the running
/// image, the slot an update goes to, and what decides whether it may go
/// there now.
#[allow(async_fn_in_trait, reason = "used with concrete types only")]
pub trait Host {
    /// The inactive app slot.
    type Sink: OtaSink;

    /// The sink writing to the inactive slot; `None` if it cannot be opened
    /// (the reason is logged by the implementation).
    fn open_sink(&self) -> Option<Self::Sink>;

    /// The running firmware as the reference for an update, with the keys
    /// it trusts (the compiled-in and the owner keys) and the state of
    /// Secure Boot.
    fn running<'a>(
        &'a self,
        trusted: &'a [[u8; 32]],
        secure_boot: Option<&'a SecureBootState>,
    ) -> Running<'a>;

    /// The Secure Boot state, if the chip enforces it.
    fn secure_boot(&self) -> Option<SecureBootState>;

    /// The build time of the firmware that was rolled back last, if any
    /// (such a build is not installed again).
    fn rolled_back(&self) -> Option<u64>;

    /// Seconds the trial of the running firmware lasts at most still;
    /// `None` when no trial runs. While it runs, the previous firmware is
    /// the rollback target and must not be overwritten.
    fn trial_remaining(&self) -> Option<u64>;

    /// The partition table is being migrated: nothing may be written.
    fn migrating(&self) -> bool;

    /// Uptime second a client last sent on the bus (an install is postponed
    /// while one is sending).
    fn last_client_send_secs(&self) -> Option<u64>;

    /// Free heap bytes, for the log.
    fn heap_free(&self) -> usize;

    /// Restarts into the new firmware.
    async fn restart(&self);
}

/// What a check, install or download works with.
pub struct Ctx<'a, H, K> {
    pub hal: &'a H,
    pub host: &'a K,
    /// Where the downloaded definitions go (and the catalog).
    pub defs: &'a defs::Store,
    /// Bound again after a definition was installed.
    pub values: &'a values::Store,
    /// The keys that sign what is downloaded.
    pub owners: &'a ownerkeys::Store,
}

impl<H, K> Clone for Ctx<'_, H, K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<H, K> Copy for Ctx<'_, H, K> {}

struct State {
    settings: Settings,
    /// Uptime (seconds) of the last finished check.
    last_check: Option<u64>,
    /// A `Date` header seen: (Unix seconds, uptime seconds when received).
    anchor: Option<(u64, u64)>,
    last_result: Option<LastResult>,
    last_error: Option<String>,
    available: Option<Manifest>,
    busy: Option<&'static str>,
    /// Uptime (seconds) of the next scheduled check.
    next_check: u64,
}

#[derive(Clone)]
enum Command {
    Check,
    Install,
    /// Download and install these device definitions.
    Definitions(Vec<String>),
    /// Fetch the list of device types the server offers.
    Catalog,
}

/// The updater. Const-constructible, to live in a `static`; the settings
/// are loaded with [`Self::load`].
pub struct Updater {
    config: Config,
    state: Mutex<RefCell<State>>,
    request: Signal<CriticalSectionRawMutex, Command>,
    finished: Signal<CriticalSectionRawMutex, ()>,
}

fn uptime(hal: &impl Clock) -> u64 {
    hal.now_ms() / 1000
}

fn random(hal: &impl Random) -> u32 {
    let bytes = hal.random16();
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

/// The bound device types that are not installed, as far as the server can
/// be asked for them.
pub fn missing_types(defs: &defs::Store, values: &values::Store) -> Vec<String> {
    values
        .missing_types(defs)
        .into_iter()
        .filter(|t| defs::valid_type_name(t))
        .collect()
}

impl Updater {
    pub const fn new(config: Config) -> Self {
        Self {
            config,
            state: Mutex::new(RefCell::new(State {
                settings: Settings {
                    auto: false,
                    channel: String::new(),
                    server: String::new(),
                    interval_h: super::DEFAULT_INTERVAL_H,
                },
                last_check: None,
                anchor: None,
                last_result: None,
                last_error: None,
                available: None,
                busy: None,
                next_check: 0,
            })),
            request: Signal::new(),
            finished: Signal::new(),
        }
    }

    fn with_state<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        critical_section::with(|cs| f(&mut self.state.borrow_ref_mut(cs)))
    }

    /// The server used: the setting, or the build's.
    fn server(&self) -> String {
        self.with_state(|s| {
            s.settings
                .effective_server(self.config.default_server)
                .to_string()
        })
    }

    /// The channel followed: the setting, or the build's.
    fn channel(&self) -> String {
        self.with_state(|s| {
            s.settings
                .effective_channel(self.config.default_channel)
                .to_string()
        })
    }

    /// The settings and state for `GET /api/updates` and the status.
    pub fn status(&self) -> UpdatesStatus {
        self.with_state(|s| {
            let (last_check, clock) = match (s.last_check, s.anchor) {
                (Some(t), Some((unix, at))) => (
                    Some(unix.saturating_add_signed(t as i64 - at as i64)),
                    "unix",
                ),
                (t, _) => (t, "uptime"),
            };
            UpdatesStatus {
                auto: s.settings.auto,
                channel: s
                    .settings
                    .effective_channel(self.config.default_channel)
                    .into(),
                default_channel: self.config.default_channel.into(),
                server: s
                    .settings
                    .effective_server(self.config.default_server)
                    .into(),
                server_setting: s.settings.server.clone(),
                default_server: self.config.default_server.into(),
                interval_h: s.settings.interval_h,
                last_check,
                clock,
                last_result: s.last_result,
                last_error: s.last_error.clone(),
                available: s.available.as_ref().map(Available::from_manifest),
                busy: s.busy,
            }
        })
    }

    // -----------------------------------------------------------------------
    // Settings storage

    /// Loads the settings; call once at boot, after the storage is ready.
    pub async fn load(&self, hal: &impl Hal) {
        let settings = Settings::from_stored(
            hal.get_u8(Key::UpdatesAuto).await,
            hal.get_str(Key::UpdatesChannel).await,
            hal.get_str(Key::UpdatesServer).await,
            hal.get_u32(Key::UpdatesInterval).await,
            self.config.default_server,
        );
        info!(
            "updates: auto {}, server {:?}, channel {:?}, every {} h",
            settings.auto,
            settings.effective_server(self.config.default_server),
            settings.effective_channel(self.config.default_channel),
            settings.interval_h
        );
        self.with_state(|s| s.settings = settings);
    }

    async fn save(hal: &impl Hal, settings: &Settings) -> Result<(), StoreError> {
        hal.set_u8(Key::UpdatesAuto, u8::from(settings.auto))
            .await?;
        hal.set_u32(Key::UpdatesInterval, settings.interval_h)
            .await?;
        for (key, value) in [
            (Key::UpdatesChannel, &settings.channel),
            (Key::UpdatesServer, &settings.server),
        ] {
            if value.is_empty() {
                // deleting a missing key is fine
                let _ = hal.delete(key).await;
            } else {
                hal.set_str(key, value.as_str()).await?;
            }
        }
        Ok(())
    }

    /// Validates, saves and applies new settings (`POST /api/updates`).
    pub async fn set_settings(
        &self,
        hal: &impl Hal,
        update: &SettingsUpdate,
    ) -> Result<UpdatesStatus, String> {
        let new = self
            .with_state(|s| s.settings.clone())
            .apply(update, self.config.default_server)
            .map_err(|e: SettingsError| e.message().to_string())?;
        Self::save(hal, &new).await.map_err(|_| {
            warn!("could not save the update settings");
            String::from("settings could not be saved")
        })?;
        info!("updates: settings changed: {new:?}");
        self.with_state(|s| {
            s.settings = new;
            // a shorter interval takes effect now
            let soon = uptime(hal)
                + next_check_at(
                    0,
                    u64::from(s.settings.interval_h) * self.config.hour_secs,
                    random(hal),
                );
            s.next_check = s.next_check.min(soon);
        });
        Ok(self.status())
    }

    // -----------------------------------------------------------------------
    // Requests from the web interface

    /// The update task is checking or installing.
    pub fn busy(&self) -> bool {
        self.with_state(|s| s.busy.is_some())
    }

    /// Marks the task busy; `false` if it already is.
    fn try_begin(&self, what: &'static str) -> bool {
        self.with_state(|s| {
            if s.busy.is_some() {
                return false;
            }
            s.busy = Some(what);
            true
        })
    }

    fn queue(&self, command: Command, what: &'static str) -> Result<(), RequestError> {
        if self.server().is_empty() {
            return Err(RequestError::NoServer);
        }
        if !self.try_begin(what) {
            return Err(RequestError::Busy);
        }
        self.finished.reset();
        self.request.signal(command);
        Ok(())
    }

    /// `POST /api/updates/check`: asks the server and returns the new status.
    pub async fn check_now(&self, hal: &impl Clock) -> Result<UpdatesStatus, RequestError> {
        self.queue(Command::Check, "checking")?;
        with_timeout(hal, CHECK_WAIT_MS, self.finished.wait())
            .await
            .map_err(|()| RequestError::Timeout)?;
        Ok(self.status())
    }

    /// `POST /api/updates/install`: installs the offered update (checking
    /// first if none is known); returns at once, the status shows the
    /// progress.
    pub fn install_now(&self, host: &impl Host) -> Result<(), RequestError> {
        if let Some(secs) = host.trial_remaining() {
            return Err(RequestError::Trial(secs));
        }
        self.queue(Command::Install, "checking")
    }

    /// Downloads and installs device definitions from the update server (in
    /// the background; `GET /api/definitions` shows the result).
    pub fn definitions_now(&self, types: Vec<String>) -> Result<(), RequestError> {
        self.queue(Command::Definitions(types), "definitions")
    }

    /// Fetches the list of device types the update server offers
    /// (`<server>/definitions/v1/index.json`) into the definitions store;
    /// waits for it.
    pub async fn catalog_now(&self, hal: &impl Clock) -> Result<(), RequestError> {
        self.queue(Command::Catalog, "definitions")?;
        with_timeout(hal, CATALOG_WAIT_MS, self.finished.wait())
            .await
            .map_err(|()| RequestError::Timeout)
    }

    /// After new bindings: fetches the missing definitions now (else the
    /// update task tries again later).
    pub fn request_missing(&self, defs: &defs::Store, values: &values::Store) {
        let missing = missing_types(defs, values);
        if missing.is_empty() {
            return;
        }
        if let Err(e) = self.definitions_now(missing) {
            info!("defs: download not started now ({e:?}), later");
        }
    }

    // -----------------------------------------------------------------------
    // The HTTP side

    /// The request target of `path` on the configured server.
    fn target_of(url: &ServerUrl, path: String) -> Target {
        Target {
            https: url.https,
            host: url.host.clone(),
            port: url.port,
            path,
        }
    }

    /// `GET path` on the server, with the whole (at most `max` bytes) body.
    async fn fetch<H: Hal, K: Host, N: Network>(
        &self,
        ctx: Ctx<'_, H, K>,
        net: &mut N,
        url: &ServerUrl,
        path: String,
        max: u64,
    ) -> Result<Vec<u8>, Error> {
        client::get(
            ctx.hal,
            net,
            self.config.user_agent,
            Self::target_of(url, path),
            |date| {
                let now = uptime(ctx.hal);
                self.with_state(|s| s.anchor = Some((date, now)));
            },
            async |response| response.body(max).await,
        )
        .await
    }

    async fn run_catalog<H: Hal, K: Host, N: Network>(&self, ctx: Ctx<'_, H, K>, net: &mut N) {
        let Ok(url) = ServerUrl::parse(&self.server()) else {
            return;
        };
        let path = defs::index_path(&url.path);
        info!("updates: fetching {}{}", url.host_header(), path);
        let body = self
            .fetch(ctx, net, &url, path, defs::MAX_INDEX_LEN as u64)
            .await;
        match body.map(|b| defs::parse_index(&b)) {
            Ok(Ok(types)) => {
                info!("updates: the server offers {} device types", types.len());
                ctx.defs.set_catalog(ctx.hal, types);
            }
            Ok(Err(e)) => {
                warn!("updates: device type list: {e}");
                ctx.defs.catalog_failed(ctx.hal);
            }
            Err(e) => {
                warn!("updates: device type list: {}", e.message());
                ctx.defs.catalog_failed(ctx.hal);
            }
        }
    }

    /// Downloads and installs each of `types`; the results go to the
    /// definitions store.
    async fn run_definitions<H: Hal, K: Host, N: Network>(
        &self,
        ctx: Ctx<'_, H, K>,
        net: &mut N,
        types: &[String],
    ) {
        let Ok(url) = ServerUrl::parse(&self.server()) else {
            ctx.defs
                .download_failed(types, "the update server URL is invalid");
            return;
        };
        for name in types {
            if !defs::valid_type_name(name) {
                ctx.defs
                    .download_failed(core::slice::from_ref(name), "invalid type name");
                continue;
            }
            let path = defs::server_path(&url.path, name);
            info!("updates: fetching {}{}", url.host_header(), path);
            match self.fetch(ctx, net, &url, path, MAX_DEFINITION_LEN).await {
                Ok(body) => Self::install_downloaded(ctx, name, &body).await,
                Err(e) => {
                    let message = e.message();
                    warn!("updates: {name}: {message}");
                    ctx.defs
                        .download_failed(core::slice::from_ref(name), &message);
                }
            }
        }
    }

    /// Installs a file fetched for type `name`; the devices are bound again
    /// after an install.
    async fn install_downloaded<H: Hal, K: Host>(ctx: Ctx<'_, H, K>, name: &str, file: &[u8]) {
        let trusted = ctx.owners.definitions_keys();
        let outcome = ctx
            .defs
            .install_downloaded(ctx.hal, &trusted, name, file, || {
                // the partition may be written now
                if ctx.host.migrating() {
                    return Err("the partition table is being migrated, try again later".into());
                }
                Ok(())
            })
            .await;
        if matches!(outcome, Some(InstallOutcome::Installed { .. })) {
            ctx.values.library_changed(ctx.defs);
        }
    }

    // -----------------------------------------------------------------------
    // Check and install

    /// Asks the server; records nothing in the state.
    async fn check<H: Hal, K: Host, N: Network>(
        &self,
        ctx: Ctx<'_, H, K>,
        net: &mut N,
    ) -> Result<(Decision, Manifest), Error> {
        let (settings_server, channel) = (self.server(), self.channel());
        let url = ServerUrl::parse(&settings_server)
            .map_err(|_| Error::Url("the update server URL is invalid"))?;
        let path = url.manifest_path(self.config.board, &channel);
        info!("updates: checking {}{}", url.host_header(), path);
        let body = self
            .fetch(ctx, net, &url, path, MAX_MANIFEST_LEN as u64)
            .await?;
        let manifest = Manifest::parse(&body).map_err(|e| Error::Manifest(e.message()))?;
        let running = ctx.host.running(&[], None);
        let build = RunningBuild {
            board: self.config.board,
            build_time: running.metadata.build_time,
            secure_version: running.secure_version,
            slot_size: running.slot_size,
            rolled_back: ctx.host.rolled_back(),
        };
        let decision = decide(&manifest, &build, &channel);
        Ok((decision, manifest))
    }

    /// A check with its bookkeeping (state, log). Returns the manifest if an
    /// update is available.
    async fn run_check<H: Hal, K: Host, N: Network>(
        &self,
        ctx: Ctx<'_, H, K>,
        net: &mut N,
    ) -> Option<Manifest> {
        self.with_state(|s| s.busy = Some("checking"));
        let result = self.check(ctx, net).await;
        let now = uptime(ctx.hal);
        self.with_state(|s| {
            s.last_check = Some(now);
            s.busy = None;
        });
        match result {
            Ok((Decision::Available, manifest)) => {
                info!(
                    "updates: {} (build {}) is available",
                    manifest.version, manifest.build_time
                );
                self.with_state(|s| {
                    s.last_result = Some(LastResult::Available);
                    s.last_error = None;
                    s.available = Some(manifest.clone());
                });
                Some(manifest)
            }
            Ok((Decision::UpToDate, _)) => {
                info!("updates: up to date");
                self.with_state(|s| {
                    s.last_result = Some(LastResult::UpToDate);
                    s.last_error = None;
                    s.available = None;
                });
                None
            }
            Ok((Decision::RolledBack, manifest)) => {
                info!(
                    "updates: {} (build {}) was rolled back before, not installing it again",
                    manifest.version, manifest.build_time
                );
                self.with_state(|s| {
                    s.last_result = Some(LastResult::UpToDate);
                    s.last_error = None;
                    s.available = None;
                });
                None
            }
            Ok((Decision::Refused(r), _)) => self.fail(r.message().to_string()),
            Err(e) => self.fail(e.message()),
        }
    }

    fn fail(&self, message: String) -> Option<Manifest> {
        warn!("updates: {message}");
        self.with_state(|s| {
            s.last_result = Some(LastResult::Error);
            s.last_error = Some(message);
            s.available = None;
            s.busy = None;
        });
        None
    }

    /// Downloads `manifest`'s image into the inactive slot; `Ok` once it is
    /// verified and activated (restart to run it).
    async fn download<H: Hal, K: Host, N: Network>(
        &self,
        ctx: Ctx<'_, H, K>,
        net: &mut N,
        manifest: &Manifest,
    ) -> Result<(), Error> {
        let (server, channel) = (self.server(), self.channel());
        let url = ServerUrl::parse(&server)
            .map_err(|_| Error::Url("the update server URL is invalid"))?;
        let path = url.file_path(self.config.board, &channel, &manifest.file);
        info!("updates: downloading {}{}", url.host_header(), path);
        let secure_boot = ctx.host.secure_boot();
        let trusted = ctx.owners.keys();
        let running = ctx.host.running(&trusted, secure_boot.as_ref());
        let mut sink = ctx.host.open_sink().ok_or(Error::Flash)?;
        let params = OtaParams {
            size: manifest.size,
            crc: manifest.crc32,
            signature: SignatureCheck::Required,
        };
        let source = Source::Server {
            manifest,
            channel: &channel,
        };
        // the image must be what the manifest announces, and the checks of
        // the session refuse everything else before the first byte is written
        let mut session =
            OtaSession::new(params, source, &running, &mut sink).map_err(Error::Image)?;
        client::get(
            ctx.hal,
            net,
            self.config.user_agent,
            Self::target_of(&url, path),
            |date| {
                let now = uptime(ctx.hal);
                self.with_state(|s| s.anchor = Some((date, now)));
            },
            async |response| {
                if response.head.content_length != u64::from(manifest.size) {
                    return Err(Error::BodySize);
                }
                let mut chunk = alloc::vec![0u8; 4096];
                let mut last_log = 0;
                loop {
                    let n = response.read(&mut chunk).await?;
                    if n == 0 {
                        break;
                    }
                    let done = session.feed(&chunk[..n]).map_err(Error::Image)?;
                    if done - last_log >= 128 * 1024 {
                        last_log = done;
                        info!(
                            "updates: {} of {} bytes (heap free {} bytes)",
                            done,
                            manifest.size,
                            ctx.host.heap_free()
                        );
                    }
                    // the eBUS driver and the web server keep running
                    // between chunks
                    ctx.hal.sleep_ms(1).await;
                }
                Ok(())
            },
        )
        .await?;
        session.finish().map_err(Error::Image)
    }

    /// Downloads and activates `manifest`; restarts on success.
    async fn run_install<H: Hal, K: Host, N: Network>(
        &self,
        ctx: Ctx<'_, H, K>,
        net: &mut N,
        manifest: Manifest,
    ) {
        // the download would overwrite the previous firmware, the rollback
        // target
        if let Some(secs) = ctx.host.trial_remaining() {
            info!(
                "updates: not installing {} while this firmware is on trial (at most {secs} s more)",
                manifest.version
            );
            self.with_state(|s| s.busy = None);
            return;
        }
        if ctx.host.migrating() {
            info!(
                "updates: not installing {} while the partition table is being migrated",
                manifest.version
            );
            self.with_state(|s| s.busy = None);
            return;
        }
        self.with_state(|s| s.busy = Some("downloading"));
        let result = self.download(ctx, net, &manifest).await;
        match result {
            Ok(()) => {
                info!("updates: {} installed, restarting", manifest.version);
                self.with_state(|s| {
                    s.last_result = Some(LastResult::Installed);
                    s.last_error = None;
                    s.available = None;
                });
                ctx.hal.sleep_ms(500).await;
                ctx.host.restart().await;
            }
            Err(e) => {
                self.fail(e.message());
            }
        }
    }

    // -----------------------------------------------------------------------
    // The task

    /// The periodic check (first a few minutes after boot, then every
    /// `interval_h` plus up to 10 %), and the commands of the web
    /// interface. Never returns; `new_net` makes the [`Network`] of a
    /// check or download (its buffers live as long as it does).
    pub async fn run<H: Hal, K: Host, N: Network>(
        &self,
        ctx: Ctx<'_, H, K>,
        mut new_net: impl FnMut() -> N,
    ) {
        let first =
            uptime(ctx.hal) + next_check_at(0, self.config.first_check_secs, random(ctx.hal));
        self.with_state(|s| s.next_check = first);
        info!("updates: first check at {first} s uptime");
        // definitions of bound device types that are not installed: fetched
        // soon after boot, then retried now and then
        let mut next_definitions = uptime(ctx.hal) + 20;
        loop {
            let (next, busy) = self.with_state(|s| (s.next_check, s.busy.is_some()));
            let wait = next.saturating_sub(uptime(ctx.hal)).clamp(1, 30);
            match select(self.request.wait(), ctx.hal.sleep_ms(wait * 1000)).await {
                Either::First(command) => {
                    {
                        info!("updates: heap free {} bytes before", ctx.host.heap_free());
                        let mut net = new_net();
                        self.command_run(ctx, command, &mut net).await;
                    }
                    info!("updates: heap free {} bytes after", ctx.host.heap_free());
                    self.finished.signal(());
                }
                Either::Second(()) => {
                    if uptime(ctx.hal) >= next && !busy {
                        self.scheduled(ctx, &mut new_net).await;
                    } else if !busy && uptime(ctx.hal) >= next_definitions {
                        next_definitions = uptime(ctx.hal) + DEFINITIONS_RETRY_SECS;
                        let missing = missing_types(ctx.defs, ctx.values);
                        if !missing.is_empty() && self.try_begin("definitions") {
                            let mut net = new_net();
                            self.run_definitions(ctx, &mut net, &missing).await;
                            self.with_state(|s| s.busy = None);
                        }
                    }
                }
            }
        }
    }

    async fn command_run<H: Hal, K: Host, N: Network>(
        &self,
        ctx: Ctx<'_, H, K>,
        command: Command,
        net: &mut N,
    ) {
        let available = match command {
            Command::Definitions(types) => {
                self.run_definitions(ctx, net, &types).await;
                self.with_state(|s| s.busy = None);
                return;
            }
            Command::Catalog => {
                self.run_catalog(ctx, net).await;
                self.with_state(|s| s.busy = None);
                return;
            }
            Command::Check => {
                self.run_check(ctx, net).await;
                return;
            }
            // an install uses what the last check offered, or asks first
            Command::Install => match self.with_state(|s| s.available.clone()) {
                Some(m) => Some(m),
                None => self.run_check(ctx, net).await,
            },
        };
        match available {
            Some(manifest) => self.run_install(ctx, net, manifest).await,
            None => self.with_state(|s| s.busy = None),
        }
    }

    /// The scheduled check; installs if `auto` is on and the bus is quiet.
    async fn scheduled<H: Hal, K: Host, N: Network>(
        &self,
        ctx: Ctx<'_, H, K>,
        new_net: &mut impl FnMut() -> N,
    ) {
        let (auto, interval_h) = self.with_state(|s| (s.settings.auto, s.settings.interval_h));
        // the next one first: a failing check must not repeat at once
        let delay = u64::from(interval_h) * self.config.hour_secs;
        let next = uptime(ctx.hal) + next_check_at(0, delay, random(ctx.hal));
        self.with_state(|s| s.next_check = next);
        info!("updates: next check at {next} s uptime");
        if !auto || !self.try_begin("checking") {
            return;
        }
        let mut net = new_net();
        let Some(manifest) = self.run_check(ctx, &mut net).await else {
            return;
        };
        if postpone_install(uptime(ctx.hal), ctx.host.last_client_send_secs()) {
            info!("updates: a client is sending on the eBUS, installing at the next check");
            return;
        }
        self.run_install(ctx, &mut net, manifest).await;
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use std::boxed::Box;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::OnceLock;
    use std::vec;

    use embassy_futures::block_on;
    use openebus_image::sector::crc32;
    use openebus_image::{Metadata, keys, secure_version, sign, synthetic};

    use super::*;
    use crate::defs::fixtures as defs_fixtures;
    use crate::hal::NetError;
    use crate::hal::mem::{Mem, MemNet, MemSink, MemSlot};
    use crate::ota::OtaError;

    const SERVER: &str = "http://updates.test/openebus";
    const MANIFEST: &str = "/openebus/ebus-v5/dev/manifest.json";
    const BUILD: u64 = 1_000;

    const KEY_PEMS: [&str; 3] = [
        include_str!("../../../openebus-image/tests/fixtures/keys/a.pem"),
        include_str!("../../../openebus-image/tests/fixtures/keys/b.pem"),
        include_str!("../../../openebus-image/tests/fixtures/keys/c.pem"),
    ];

    fn key_id(k: usize) -> [u8; 32] {
        keys::key_id(&keys::parse_public_pem(KEY_PEMS[k]).unwrap()).unwrap()
    }

    fn spec(version: &str, build_time: u64) -> synthetic::Spec<'_> {
        synthetic::Spec {
            board: "ebus-v5",
            version,
            build_time,
            ..synthetic::Spec::default()
        }
    }

    /// The new image signed by key a (trusted), by key c (not trusted), and
    /// an unsigned one; made once (RSA is slow in debug builds).
    struct Images {
        signed: Vec<u8>,
        untrusted: Vec<u8>,
    }

    fn images() -> &'static Images {
        static I: OnceLock<Images> = OnceLock::new();
        I.get_or_init(|| {
            let image = synthetic::image(&spec("2.0.0", 2_000));
            let sign_with = |k: usize| {
                sign::sign(&image, &keys::parse_private_pem(KEY_PEMS[k]).unwrap())
                    .unwrap()
                    .0
            };
            Images {
                signed: sign_with(0),
                untrusted: sign_with(2),
            }
        })
    }

    fn manifest_for(image: &[u8], channel: &str) -> String {
        let m = Metadata::parse(image).unwrap();
        std::format!(
            r#"{{"format":1,"board":"{}","channel":"{channel}","version":"{}","build_time":{},"secure_version":{},"commit":"{}","size":{},"crc32":{},"file":"fw.bin"}}"#,
            m.board,
            m.version,
            m.build_time,
            secure_version(image).unwrap(),
            m.commit,
            image.len(),
            crc32(image)
        )
    }

    struct TestHost {
        image: Vec<u8>,
        slot: Rc<MemSlot>,
        trial: Cell<Option<u64>>,
        migrating: Cell<bool>,
        rolled_back: Cell<Option<u64>>,
        sending: Cell<Option<u64>>,
        restarts: Cell<u32>,
    }

    impl Host for TestHost {
        type Sink = MemSink;

        fn open_sink(&self) -> Option<MemSink> {
            self.slot.open()
        }

        fn running<'a>(
            &'a self,
            trusted: &'a [[u8; 32]],
            secure_boot: Option<&'a SecureBootState>,
        ) -> Running<'a> {
            Running {
                metadata: Metadata::parse(&self.image).unwrap(),
                trusted_keys: trusted,
                secure_boot,
                secure_version: 0,
                slot_size: self.slot.size,
                now_ms: || 0,
            }
        }

        fn secure_boot(&self) -> Option<SecureBootState> {
            None
        }

        fn rolled_back(&self) -> Option<u64> {
            self.rolled_back.get()
        }

        fn trial_remaining(&self) -> Option<u64> {
            self.trial.get()
        }

        fn migrating(&self) -> bool {
            self.migrating.get()
        }

        fn last_client_send_secs(&self) -> Option<u64> {
            self.sending.get()
        }

        fn heap_free(&self) -> usize {
            0
        }

        async fn restart(&self) {
            self.restarts.set(self.restarts.get() + 1);
        }
    }

    struct Rig {
        hal: Mem,
        host: TestHost,
        net: MemNet,
        defs: defs::Store,
        values: values::Store,
        owners: ownerkeys::Store,
        up: Updater,
    }

    fn config(default_server: &'static str) -> Config {
        Config {
            default_server,
            default_channel: "dev",
            board: "ebus-v5",
            user_agent: "test/1",
            first_check_secs: 300,
            hour_secs: 3600,
        }
    }

    impl Rig {
        fn new() -> Self {
            Self::with_server(SERVER)
        }

        fn with_server(server: &'static str) -> Self {
            let trusted: &'static [[u8; 32]] = Box::leak(Box::new([key_id(0)]));
            let names: &'static [&'static str] = Box::leak(Box::new(["a"]));
            let hal = Mem::new();
            let defs = defs::Store::new(defs_fixtures::base());
            defs.init(&hal);
            Self {
                hal,
                host: TestHost {
                    image: synthetic::image(&spec("1.0.0", BUILD)),
                    slot: MemSlot::new(0x1f_0000),
                    trial: Cell::new(None),
                    migrating: Cell::new(false),
                    rolled_back: Cell::new(None),
                    sending: Cell::new(None),
                    restarts: Cell::new(0),
                },
                net: MemNet::new(),
                defs,
                values: values::Store::new(),
                owners: ownerkeys::Store::new(trusted, names, trusted),
                up: Updater::new(config(server)),
            }
        }

        fn ctx(&self) -> Ctx<'_, Mem, TestHost> {
            Ctx {
                hal: &self.hal,
                host: &self.host,
                defs: &self.defs,
                values: &self.values,
                owners: &self.owners,
            }
        }

        fn run(&self, command: Command) {
            // as the task does: the command was queued, which marked it busy
            self.up.with_state(|s| s.busy = Some("checking"));
            let mut net = self.net.clone();
            block_on(self.up.command_run(self.ctx(), command, &mut net));
        }

        fn error(&self) -> String {
            self.up.status().last_error.unwrap_or_default()
        }
    }

    // --- settings ---

    #[test]
    fn settings_are_saved_and_loaded() {
        let r = Rig::new();
        let update = SettingsUpdate {
            auto: Some(true),
            channel: Some("beta".into()),
            server: Some("http://other.test/x".into()),
            interval_h: Some(6),
        };
        let status = block_on(r.up.set_settings(&r.hal, &update)).unwrap();
        assert!(status.auto);
        assert_eq!(status.channel, "beta");
        assert_eq!(status.server, "http://other.test/x");
        assert_eq!(status.server_setting, "http://other.test/x");
        assert_eq!(status.default_server, SERVER);
        // the types and keys of the NVS on the device
        assert_eq!(r.hal.byte(Key::UpdatesAuto), Some(1));
        assert_eq!(r.hal.word(Key::UpdatesInterval), Some(6));
        assert_eq!(r.hal.text(Key::UpdatesChannel).as_deref(), Some("beta"));
        let again = Updater::new(config(SERVER));
        block_on(again.load(&r.hal));
        assert_eq!(again.status(), status);
        // empty means the build's default: the keys go
        let reset = SettingsUpdate {
            channel: Some(String::new()),
            server: Some(String::new()),
            ..SettingsUpdate::default()
        };
        let status = block_on(r.up.set_settings(&r.hal, &reset)).unwrap();
        assert_eq!(
            (status.channel.as_str(), status.server.as_str()),
            ("dev", SERVER)
        );
        assert_eq!(r.hal.text(Key::UpdatesChannel), None);
        assert_eq!(r.hal.text(Key::UpdatesServer), None);
    }

    #[test]
    fn invalid_settings_change_nothing() {
        let r = Rig::new();
        let bad = SettingsUpdate {
            interval_h: Some(0),
            ..SettingsUpdate::default()
        };
        let e = block_on(r.up.set_settings(&r.hal, &bad)).unwrap_err();
        assert_eq!(e, SettingsError::Interval.message());
        assert_eq!(r.hal.word(Key::UpdatesInterval), None);
        // automatic updates need a server
        let none = Rig::with_server("");
        let auto = SettingsUpdate {
            auto: Some(true),
            ..SettingsUpdate::default()
        };
        let e = block_on(none.up.set_settings(&none.hal, &auto)).unwrap_err();
        assert_eq!(e, SettingsError::NoServer.message());
    }

    #[test]
    fn a_storage_failure_is_reported() {
        let r = Rig::new();
        r.hal.fail_writes.set(true);
        let update = SettingsUpdate {
            interval_h: Some(3),
            ..SettingsUpdate::default()
        };
        let e = block_on(r.up.set_settings(&r.hal, &update)).unwrap_err();
        assert_eq!(e, "settings could not be saved");
        assert_eq!(r.up.status().interval_h, 24);
    }

    #[test]
    fn a_shorter_interval_brings_the_next_check_forward() {
        let r = Rig::new();
        r.up.with_state(|s| s.next_check = 1_000_000);
        let update = SettingsUpdate {
            interval_h: Some(1),
            ..SettingsUpdate::default()
        };
        block_on(r.up.set_settings(&r.hal, &update)).unwrap();
        let next = r.up.with_state(|s| s.next_check);
        assert!((3600..3600 + 361).contains(&next), "{next}");
    }

    // --- requests ---

    #[test]
    fn requests_need_a_server_and_an_idle_task() {
        let none = Rig::with_server("");
        assert_eq!(none.up.definitions_now(vec![]), Err(RequestError::NoServer));
        let r = Rig::new();
        assert_eq!(r.up.install_now(&r.host), Ok(()));
        assert!(r.up.busy());
        assert_eq!(r.up.install_now(&r.host), Err(RequestError::Busy));
        assert_eq!(r.up.definitions_now(vec![]), Err(RequestError::Busy));
        let r = Rig::new();
        r.host.trial.set(Some(42));
        assert_eq!(r.up.install_now(&r.host), Err(RequestError::Trial(42)));
        assert!(!r.up.busy());
    }

    #[test]
    fn a_waiting_check_times_out_on_the_clock() {
        let r = Rig::new();
        // nobody runs the task: the (fake) clock runs out
        let result = block_on(r.up.check_now(&r.hal));
        assert_eq!(result, Err(RequestError::Timeout));
    }

    // --- check ---

    #[test]
    fn a_check_finds_the_update() {
        let r = Rig::new();
        r.net
            .serve(MANIFEST, manifest_for(&images().signed, "dev").as_bytes());
        r.run(Command::Check);
        let s = r.up.status();
        assert_eq!(s.last_result, Some(LastResult::Available));
        assert_eq!(s.available.unwrap().version, "2.0.0");
        assert_eq!(s.busy, None);
        assert!(s.last_check.is_some());
        let asked = &r.net.requests()[0];
        assert_eq!(
            (asked.host.as_str(), asked.port, asked.https),
            ("updates.test", 80, false)
        );
    }

    #[test]
    fn an_older_manifest_is_up_to_date() {
        let r = Rig::new();
        let old = synthetic::image(&spec("0.9.0", BUILD - 1));
        r.net.serve(MANIFEST, manifest_for(&old, "dev").as_bytes());
        r.run(Command::Check);
        assert_eq!(r.up.status().last_result, Some(LastResult::UpToDate));
        assert_eq!(r.up.status().available, None);
    }

    #[test]
    fn a_rolled_back_build_is_not_offered_again() {
        let r = Rig::new();
        r.host.rolled_back.set(Some(2_000));
        r.net
            .serve(MANIFEST, manifest_for(&images().signed, "dev").as_bytes());
        r.run(Command::Check);
        assert_eq!(r.up.status().last_result, Some(LastResult::UpToDate));
    }

    #[test]
    fn a_manifest_for_another_channel_is_refused() {
        let r = Rig::new();
        r.net.serve(
            MANIFEST,
            manifest_for(&images().signed, "release").as_bytes(),
        );
        r.run(Command::Check);
        assert_eq!(r.up.status().last_result, Some(LastResult::Error));
        assert_eq!(r.error(), "server offers an image for another channel");
        assert_eq!(r.up.status().available, None);
    }

    #[test]
    fn failures_are_shown_in_the_status() {
        let r = Rig::new();
        r.run(Command::Check);
        assert_eq!(r.error(), "not found on the server (HTTP 404)");
        r.net.route(
            MANIFEST,
            b"HTTP/1.1 503 Busy\r\nContent-Length: 0\r\n\r\n".to_vec(),
        );
        r.run(Command::Check);
        assert_eq!(r.error(), "server answered HTTP 503");
        r.net.serve(MANIFEST, b"{nonsense");
        r.run(Command::Check);
        assert_eq!(r.error(), "manifest is not valid JSON");
        r.net.serve(MANIFEST, &[b' '; 3000]);
        r.run(Command::Check);
        assert_eq!(r.error(), "server response has an unexpected size");
        for (e, text) in [
            (NetError::Dns, "server name not found"),
            (NetError::Connect, "could not connect to the server"),
            (NetError::Timeout, "the server did not answer in time"),
            (
                NetError::Tls,
                "TLS handshake failed (the server must support TLS 1.3)",
            ),
            (
                NetError::Unsupported("https is not simulated"),
                "https is not simulated",
            ),
        ] {
            r.net.fail_connect(Some(e));
            r.run(Command::Check);
            assert_eq!(r.error(), text);
        }
        // and a good answer clears the error
        r.net.fail_connect(None);
        r.net
            .serve(MANIFEST, manifest_for(&images().signed, "dev").as_bytes());
        r.run(Command::Check);
        assert_eq!(r.error(), "");
    }

    #[test]
    fn redirects_are_followed_up_to_three() {
        let r = Rig::new();
        r.net
            .redirect(MANIFEST, "http://mirror.test:8080/m/one.json");
        r.net.redirect("/m/one.json", "two.json");
        r.net.serve(
            "/m/two.json",
            manifest_for(&images().signed, "dev").as_bytes(),
        );
        r.run(Command::Check);
        assert_eq!(r.up.status().last_result, Some(LastResult::Available));
        let asked = r.net.requests();
        assert_eq!(asked.len(), 3);
        assert_eq!(
            (asked[1].host.as_str(), asked[1].port),
            ("mirror.test", 8080)
        );
        assert_eq!(asked[2].path, "/m/two.json");
        // a loop gives up
        let r = Rig::new();
        r.net.redirect(MANIFEST, MANIFEST);
        r.run(Command::Check);
        assert_eq!(r.error(), "too many redirects");
        assert_eq!(r.net.requests().len(), 4);
    }

    #[test]
    fn a_date_header_gives_the_clock() {
        let r = Rig::new();
        let body = manifest_for(&images().signed, "dev");
        let head = std::format!(
            "HTTP/1.1 200 OK\r\nDate: Sat, 20 Dec 2026 12:00:00 GMT\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        r.net.route(MANIFEST, head.into_bytes());
        r.hal.advance_ms(5_000);
        r.run(Command::Check);
        let s = r.up.status();
        assert_eq!(s.clock, "unix");
        assert_eq!(s.last_check, Some(1_797_768_000));
    }

    // --- install ---

    fn offer(r: &Rig, image: &[u8]) {
        r.net.serve(MANIFEST, manifest_for(image, "dev").as_bytes());
        r.net.serve("/openebus/ebus-v5/dev/fw.bin", image);
    }

    #[test]
    fn an_update_is_installed_and_the_adapter_restarts() {
        let r = Rig::new();
        let image = &images().signed;
        offer(&r, image);
        r.run(Command::Install);
        let s = r.up.status();
        assert_eq!(
            s.last_result,
            Some(LastResult::Installed),
            "{:?}",
            s.last_error
        );
        assert_eq!(s.available, None);
        assert_eq!(r.host.restarts.get(), 1);
        assert_eq!(r.host.slot.activated().as_ref(), Some(image));
    }

    #[test]
    fn an_install_uses_what_the_last_check_offered() {
        let r = Rig::new();
        offer(&r, &images().signed);
        r.run(Command::Check);
        assert_eq!(r.net.requests().len(), 1);
        r.run(Command::Install);
        // the manifest was not asked again
        assert_eq!(r.net.paths(), [MANIFEST, "/openebus/ebus-v5/dev/fw.bin"]);
    }

    #[test]
    fn an_image_of_an_untrusted_key_is_refused() {
        let r = Rig::new();
        offer(&r, &images().untrusted);
        r.run(Command::Install);
        let s = r.up.status();
        assert_eq!(s.last_result, Some(LastResult::Error));
        assert_eq!(r.error(), OtaError::UntrustedKey.message());
        assert_eq!(r.host.restarts.get(), 0);
        // nothing is activated
        assert_eq!(r.host.slot.activated(), None);
    }

    #[test]
    fn a_download_that_differs_from_the_manifest_is_refused() {
        let r = Rig::new();
        let image = &images().signed;
        let mut damaged = image.clone();
        damaged[10_000] ^= 1;
        r.net.serve(MANIFEST, manifest_for(image, "dev").as_bytes());
        r.net.serve("/openebus/ebus-v5/dev/fw.bin", &damaged);
        r.run(Command::Install);
        assert_eq!(r.up.status().last_result, Some(LastResult::Error));
        assert_eq!(r.host.slot.activated(), None);
        // a body of another length
        r.net
            .serve("/openebus/ebus-v5/dev/fw.bin", &image[..image.len() - 4096]);
        r.run(Command::Install);
        assert_eq!(r.error(), "server response has an unexpected size");
    }

    #[test]
    fn no_install_during_a_trial_or_a_migration() {
        let r = Rig::new();
        offer(&r, &images().signed);
        r.host.trial.set(Some(30));
        r.run(Command::Install);
        assert!(!r.up.busy());
        // the check ran, the image was not asked for
        assert_eq!(r.net.requests().len(), 1);
        r.host.trial.set(None);
        r.host.migrating.set(true);
        r.run(Command::Install);
        assert!(!r.up.busy());
        // what the check offered is used, the manifest is not asked again
        assert_eq!(r.net.requests().len(), 1);
        assert_eq!(r.host.slot.activated(), None);
    }

    #[test]
    fn a_slot_that_cannot_be_opened_is_an_error() {
        let r = Rig::new();
        offer(&r, &images().signed);
        r.host.slot.fail_open.set(true);
        r.run(Command::Install);
        assert_eq!(r.error(), "could not open the update slot");
    }

    #[test]
    fn the_scheduled_check_installs_only_with_auto_on_and_a_quiet_bus() {
        let r = Rig::new();
        offer(&r, &images().signed);
        let mut new_net = {
            let net = r.net.clone();
            move || net.clone()
        };
        // auto off: nothing is asked
        block_on(r.up.scheduled(r.ctx(), &mut new_net));
        assert!(r.net.requests().is_empty());
        assert!(!r.up.busy());
        let on = SettingsUpdate {
            auto: Some(true),
            ..SettingsUpdate::default()
        };
        block_on(r.up.set_settings(&r.hal, &on)).unwrap();
        // a client sent a moment ago: checked, not installed
        r.host.sending.set(Some(0));
        r.hal.advance_ms(10_000);
        block_on(r.up.scheduled(r.ctx(), &mut new_net));
        assert_eq!(r.up.status().last_result, Some(LastResult::Available));
        assert_eq!(r.host.restarts.get(), 0);
        // the next check is a day away, plus up to 10 %
        let next = r.up.with_state(|s| s.next_check);
        assert!((10 + 86_400..10 + 86_400 + 8_641).contains(&next), "{next}");
        // quiet again
        r.host.sending.set(None);
        r.up.with_state(|s| s.busy = None);
        block_on(r.up.scheduled(r.ctx(), &mut new_net));
        assert_eq!(r.up.status().last_result, Some(LastResult::Installed));
        assert_eq!(r.host.restarts.get(), 1);
    }

    // --- definitions ---

    #[test]
    fn the_catalog_is_fetched() {
        let r = Rig::new();
        r.net.serve(
            "/openebus/definitions/v1/index.json",
            br#"{"version":1,"types":[{"name":"acme/heater","title":"Heater"}]}"#,
        );
        r.run(Command::Catalog);
        assert!(r.defs.library_json().contains("acme/heater"));
        assert!(!r.defs.catalog_stale(&r.hal));
        assert!(!r.up.busy());
        // a broken one counts as failed
        r.net.serve("/openebus/definitions/v1/index.json", b"{}");
        r.run(Command::Catalog);
        assert!(!r.up.busy());
    }

    #[test]
    fn a_failed_catalog_is_not_asked_again_at_once() {
        let r = Rig::new();
        assert!(r.defs.catalog_stale(&r.hal));
        r.run(Command::Catalog);
        assert!(!r.defs.catalog_stale(&r.hal));
    }

    fn bind(r: &Rig, name: &str) {
        // the type is in the catalog of the server
        r.defs.set_catalog(
            &r.hal,
            vec![defs::CatalogEntry {
                name: name.into(),
                title: String::new(),
                description: String::new(),
            }],
        );
        let setting = crate::values::DeviceSetting {
            address: openebus_api::Byte(8),
            name: "heater".into(),
            device_type: Some(name.into()),
        };
        block_on(r.values.set(&r.hal, &r.defs, &[setting])).unwrap();
    }

    #[test]
    fn missing_definitions_are_downloaded_and_the_devices_bound() {
        let r = Rig::new();
        bind(&r, "acme/heater");
        assert_eq!(missing_types(&r.defs, &r.values), ["acme/heater"]);
        let file = defs_fixtures::signed(&defs_fixtures::device_image("acme/heater", "Heater"), 0);
        r.net
            .serve("/openebus/definitions/v1/acme/heater.oedf", &file);
        r.run(Command::Definitions(missing_types(&r.defs, &r.values)));
        assert!(r.defs.is_installed("acme/heater"));
        assert!(missing_types(&r.defs, &r.values).is_empty());
        assert!(!r.up.busy());
    }

    #[test]
    fn a_failed_definition_download_shows_why() {
        let r = Rig::new();
        bind(&r, "acme/heater");
        r.run(Command::Definitions(vec![
            "acme/heater".into(),
            "bad name".into(),
        ]));
        let status = r
            .defs
            .status_json(&r.hal, missing_types(&r.defs, &r.values));
        assert!(
            status.contains("not found on the server (HTTP 404)"),
            "{status}"
        );
        assert!(status.contains("invalid type name"), "{status}");
        // signed by a key nobody trusts: refused
        let file = defs_fixtures::signed(&defs_fixtures::device_image("acme/heater", "Heater"), 1);
        r.net
            .serve("/openebus/definitions/v1/acme/heater.oedf", &file);
        r.run(Command::Definitions(vec!["acme/heater".into()]));
        assert!(!r.defs.is_installed("acme/heater"));
        // while the partition table migrates: not written
        let good = defs_fixtures::signed(&defs_fixtures::device_image("acme/heater", "Heater"), 0);
        r.net
            .serve("/openebus/definitions/v1/acme/heater.oedf", &good);
        r.host.migrating.set(true);
        r.run(Command::Definitions(vec!["acme/heater".into()]));
        assert!(!r.defs.is_installed("acme/heater"));
        r.host.migrating.set(false);
        r.run(Command::Definitions(vec!["acme/heater".into()]));
        assert!(r.defs.is_installed("acme/heater"));
    }

    #[test]
    fn a_definition_that_is_not_the_one_asked_for_is_refused() {
        let r = Rig::new();
        let file = defs_fixtures::signed(&defs_fixtures::device_image("acme/other", "Other"), 0);
        r.net
            .serve("/openebus/definitions/v1/acme/heater.oedf", &file);
        r.run(Command::Definitions(vec!["acme/heater".into()]));
        assert!(!r.defs.is_installed("acme/heater"));
        let status = r.defs.status_json(&r.hal, vec!["acme/heater".into()]);
        assert!(
            status.contains("the server sent acme/other instead"),
            "{status}"
        );
    }

    #[test]
    fn requested_downloads_are_queued_once() {
        let r = Rig::new();
        bind(&r, "acme/heater");
        r.up.request_missing(&r.defs, &r.values);
        assert!(r.up.busy());
        // nothing missing, or busy: nothing is queued
        let again = Rig::new();
        again.up.request_missing(&again.defs, &again.values);
        assert!(!again.up.busy());
    }
}
