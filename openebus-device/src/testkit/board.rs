//! The test kit's [`Board`]: a made-up device with a button, a RAM slot,
//! a running image and a WiFi network that a test controls, and the bus
//! that the telegrams of [`TestDevice::telegram`](super::TestDevice::telegram)
//! go to.

extern crate std;

use alloc::collections::VecDeque;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::future::poll_fn;
use core::net::Ipv4Addr;
use core::task::{Poll, Waker};
use std::panic::resume_unwind;

use openebus_api::FromDevice;
use openebus_image::Metadata;

use super::conn::MemConn;
use super::hal::KitHal;
use crate::api::SendRequest;
use crate::auth::Login;
use crate::defs;
use crate::device::{Board, BoardConn, BoardInfo};
use crate::driver::DriverStats;
use crate::hal::mem::{Mem, MemSink, MemSlot};
use crate::hal::{Button, Clock, Key, Storage};
use crate::ota::{Confirm, OtaError, OtaParams, Running};
use crate::rollback::{LastRollback, RollbackStatus, TrialStatus};
use crate::secureboot::SecureBootState;
use crate::selfcheck::SignatureStatus;
use crate::server::File;
use crate::status::Losses;
use crate::timing::ArbitrationStats;
use crate::ws::{Bus, BusSession, Incoming, OpenError, PENDING_PER_CLIENT};

/// The board id of the kit's device: manifests and images are for it.
pub const BOARD: &str = "kit";
/// The name the status and the WebSocket greeting show.
pub const BOARD_NAME: &str = "Kit board";
/// Size of the update slot.
pub const SLOT_SIZE: u32 = 0x1f_0000;
/// How long a confirmation waits for the press (as on the adapter).
const CONFIRM_MS: u64 = 60_000;

/// What the device asked for when it wanted to restart: the panic the fake
/// board's `restart` unwinds with (see [`TestDevice::expect_restart`]).
///
/// [`TestDevice::expect_restart`]: super::TestDevice::expect_restart
#[derive(Debug, Clone, Copy)]
pub struct RestartRequested;

/// What the boards of all boots of one [`TestDevice`] share.
pub(super) struct Shared {
    pub mem: Rc<Mem>,
    pub slot: Rc<MemSlot>,
    pub ssid: RefCell<Option<String>>,
    pub trial: Cell<Option<u64>>,
    pub rolled_back: Cell<Option<u64>>,
    pub migrating: Cell<bool>,
    pub restarts: Cell<u32>,
    /// The boot ended with a restart that nobody has rebooted from.
    pub down: Cell<bool>,
    /// A press for the waiting confirmation.
    pub pressed: Cell<bool>,
    /// The press of the owner is due at this time.
    pub press_at: Cell<Option<u64>>,
    pub log: RefCell<Vec<u8>>,
}

/// The data of one boot's board.
pub(super) struct BoardData {
    pub shared: Rc<Shared>,
    pub hal: &'static KitHal,
    pub defs: &'static defs::Store,
    pub login: &'static Login,
    pub bus: KitBus,
    /// The running image (metadata and header only matter).
    pub image: Vec<u8>,
    pub boot_id: u64,
}

/// The device-specific part of the kit's device: what the status shows,
/// the button, WiFi, restarts. A test controls it through the
/// [`TestDevice`](super::TestDevice).
#[derive(Clone, Copy)]
pub struct KitBoard(pub(super) &'static BoardData);

impl KitBoard {
    fn metadata(&self) -> Metadata<'_> {
        Metadata::parse(&self.0.image).expect("the running image has metadata")
    }
}

/// The button, claimed for one confirmation.
pub struct KitConfirm {
    board: KitBoard,
    what: &'static str,
}

impl Confirm for KitConfirm {
    fn claim(&mut self) -> Result<(), OtaError> {
        let b = self.board.0;
        if b.login.button_pending_ms(b.hal).is_some() || b.hal.confirm_waiting_ms().is_some() {
            log::warn!("the button is waiting for something else: {}", self.what);
            return Err(OtaError::ButtonBusy);
        }
        b.shared.pressed.set(false);
        b.hal.set_confirm_waiting(Some(CONFIRM_MS));
        Ok(())
    }

    /// Waits for the press ([`TestDevice::press_button`] or
    /// [`TestDevice::press_button_in`]) for a minute of fake time;
    /// without one the confirmation fails then.
    ///
    /// [`TestDevice::press_button`]: super::TestDevice::press_button
    /// [`TestDevice::press_button_in`]: super::TestDevice::press_button_in
    async fn wait(self) -> Result<(), OtaError> {
        let b = self.board.0;
        let deadline = b.hal.now_ms() + CONFIRM_MS;
        b.hal.wake_at(deadline);
        let pressed = poll_fn(|_| {
            if b.shared.pressed.get() {
                Poll::Ready(true)
            } else if b.hal.now_ms() >= deadline {
                Poll::Ready(false)
            } else {
                Poll::Pending
            }
        })
        .await;
        b.hal.set_confirm_waiting(None);
        b.shared.pressed.set(false);
        if pressed {
            Ok(())
        } else {
            Err(OtaError::NotConfirmed)
        }
    }
}

impl Board for KitBoard {
    type Confirm = KitConfirm;
    type Sink = MemSink;
    type Bus = KitBus;

    fn bus(&self) -> &KitBus {
        &self.0.bus
    }

    fn identity(&self) -> (&str, &str) {
        (self.metadata().version, BOARD_NAME)
    }

    fn info(&self) -> BoardInfo<'_> {
        let b = self.0;
        let m = self.metadata();
        let shared = &b.shared;
        BoardInfo {
            version: m.version,
            commit: m.commit,
            // the build id is made of the build time elsewhere; any text will do
            build: "kit-build",
            board: BOARD_NAME,
            board_id: m.board,
            channel: m.channel,
            dirty: m.dirty(),
            build_time: m.build_time,
            secure_version: openebus_image::secure_version(&b.image).unwrap_or(0),
            signature: SignatureStatus::Unsigned,
            secure_boot: SecureBootState::off(),
            chip_signed: None,
            boot_id: b.boot_id,
            ip: Ipv4Addr::new(10, 0, 0, 2),
            rssi: Some(-55),
            free_heap: 100_000,
            heap_total: 200_000,
            heap_peak: 150_000,
            stack_total: 0,
            stack_peak: 0,
            ram_total: 300_000,
            image_size: Some(b.image.len() as u32),
            slot_size: Some(SLOT_SIZE),
            flash_size: 4 << 20,
            tx_rest_ok: None,
            bus: DriverStats::default(),
            losses: Losses::default(),
            arbitration: ArbitrationStats::new(),
            log_port: 0,
            rollback: RollbackStatus {
                trial: shared.trial.get().map(|deadline_s| TrialStatus {
                    deadline_s,
                    waiting_for: vec![],
                }),
                last_rollback: shared.rolled_back.get().map(|t| LastRollback {
                    build: alloc::format!("{t}"),
                    reason: "test".into(),
                }),
            },
        }
    }

    fn ssid(&self) -> Option<String> {
        self.0.shared.ssid.borrow().clone()
    }

    async fn save_wifi(&self, ssid: &str, _password: &str) -> Result<(), &'static str> {
        if ssid.is_empty() {
            return Err("the network name is empty");
        }
        *self.0.shared.ssid.borrow_mut() = Some(ssid.into());
        Ok(())
    }

    async fn forget_wifi(&self) -> Result<(), &'static str> {
        *self.0.shared.ssid.borrow_mut() = None;
        Ok(())
    }

    /// As the firmware: every stored setting is deleted (the WiFi network
    /// is kept with `keep_wifi`), the definitions are marked obsolete and
    /// erased at the next boot.
    async fn factory_reset(&self, keep_wifi: bool) -> Result<(), &'static str> {
        let b = self.0;
        for key in [
            Key::Address,
            Key::TxEnabled,
            Key::Lockout,
            Key::Retries,
            Key::WebPassword,
            Key::AllowPlain,
            Key::OwnerKeys,
            Key::Devices,
            Key::UpdatesAuto,
            Key::UpdatesChannel,
            Key::UpdatesServer,
            Key::UpdatesInterval,
            Key::Mqtt,
            Key::MqttCa,
        ] {
            b.hal.delete(key).await.map_err(|_| "cannot delete")?;
        }
        if !keep_wifi {
            *b.shared.ssid.borrow_mut() = None;
        }
        b.defs.forget_all(b.hal);
        Ok(())
    }

    /// Counts the restart and unwinds with [`RestartRequested`] (the
    /// executor of the kit catches it).
    async fn restart(&self) -> ! {
        let shared = &self.0.shared;
        shared.restarts.set(shared.restarts.get() + 1);
        shared.down.set(true);
        resume_unwind(alloc::boxed::Box::new(RestartRequested))
    }

    fn trial_remaining(&self) -> Option<u64> {
        self.0.shared.trial.get()
    }

    async fn dismiss_rollback(&self) {
        self.0.shared.rolled_back.set(None);
    }

    fn rolled_back(&self) -> Option<u64> {
        self.0.shared.rolled_back.get()
    }

    fn migrating(&self) -> bool {
        self.0.shared.migrating.get()
    }

    fn confirm(&self, what: &'static str) -> KitConfirm {
        KitConfirm { board: *self, what }
    }

    fn file(&self, _path: &str) -> Option<&'static File> {
        None
    }

    fn open_sink(&self) -> Option<MemSink> {
        self.0.shared.slot.open()
    }

    fn running<'a>(
        &'a self,
        trusted: &'a [[u8; 32]],
        secure_boot: Option<&'a SecureBootState>,
    ) -> Running<'a> {
        Running {
            metadata: self.metadata(),
            trusted_keys: trusted,
            secure_boot,
            secure_version: openebus_image::secure_version(&self.0.image).unwrap_or(0),
            slot_size: SLOT_SIZE,
            now_ms: || 0,
        }
    }

    fn secure_boot(&self) -> Option<SecureBootState> {
        None
    }

    fn heap_free(&self) -> usize {
        100_000
    }
}

impl BoardConn<MemConn> for KitBoard {
    /// The text a test put in the log ([`TestDevice::set_log`]).
    ///
    /// [`TestDevice::set_log`]: super::TestDevice::set_log
    async fn write_log(&self, conn: &mut MemConn) -> Result<(), core::convert::Infallible> {
        use embedded_io_async::Write;
        let log = self.0.shared.log.borrow().clone();
        conn.write_all(&log).await
    }

    /// Not simulated: answers `501` (as the simulator does).
    async fn firmware_upload(&self, conn: &mut MemConn, _p: Option<OtaParams>, _i: &[u8]) {
        let _ = crate::server::respond(
            conn,
            "501 Not Implemented",
            "text/plain",
            b"ERROR:not in the test kit\n",
        )
        .await;
    }
}

// ---------------------------------------------------------------------------
// The bus

struct Mailbox {
    queue: RefCell<VecDeque<Incoming>>,
    waker: RefCell<Option<Waker>>,
}

impl Mailbox {
    fn push(&self, msg: Incoming) {
        self.queue.borrow_mut().push_back(msg);
        if let Some(w) = self.waker.borrow_mut().take() {
            w.wake();
        }
    }
}

#[derive(Default)]
struct BusInner {
    sessions: RefCell<Vec<(u32, Rc<Mailbox>)>>,
    requests: RefCell<Vec<SendRequest>>,
}

/// The eBUS as the WebSocket sessions see it: the events a test feeds
/// ([`TestDevice::telegram`](super::TestDevice::telegram)) go to every
/// session; a send request is recorded and answered with success at once.
#[derive(Clone, Default)]
pub struct KitBus(Rc<BusInner>);

impl KitBus {
    /// Publishes an event to every session.
    pub(super) fn publish(&self, msg: FromDevice) {
        for (_, mailbox) in self.0.sessions.borrow().iter() {
            mailbox.push(Incoming::Event(msg.clone()));
        }
    }

    /// The send requests clients made so far.
    pub(super) fn requests(&self) -> Vec<SendRequest> {
        self.0.requests.borrow().clone()
    }

    pub(super) fn sessions(&self) -> usize {
        self.0.sessions.borrow().len()
    }
}

/// One connection's subscription.
pub struct KitSession {
    bus: KitBus,
    conn: u32,
    mailbox: Rc<Mailbox>,
}

impl Drop for KitSession {
    fn drop(&mut self) {
        self.bus
            .0
            .sessions
            .borrow_mut()
            .retain(|(c, _)| *c != self.conn);
    }
}

impl BusSession for KitSession {
    async fn next(&mut self) -> Incoming {
        poll_fn(|cx| {
            if let Some(msg) = self.mailbox.queue.borrow_mut().pop_front() {
                return Poll::Ready(msg);
            }
            *self.mailbox.waker.borrow_mut() = Some(cx.waker().clone());
            Poll::Pending
        })
        .await
    }
}

impl Bus for KitBus {
    type Session = KitSession;
    const MAX_CLIENTS: usize = 5;

    fn open(&self, conn: u32) -> Result<KitSession, OpenError> {
        let _ = PENDING_PER_CLIENT;
        let mailbox = Rc::new(Mailbox {
            queue: RefCell::new(VecDeque::new()),
            waker: RefCell::new(None),
        });
        self.0.sessions.borrow_mut().push((conn, mailbox.clone()));
        Ok(KitSession {
            bus: self.clone(),
            conn,
            mailbox,
        })
    }

    fn request(&self, request: SendRequest) -> bool {
        let result = openebus_api::ResultMsg::ok(request.id, None);
        let conn = request.conn;
        self.0.requests.borrow_mut().push(request);
        if let Some((_, m)) = self.0.sessions.borrow().iter().find(|(c, _)| *c == conn) {
            m.push(Incoming::Result(FromDevice::Result(result)));
        }
        true
    }

    fn broadcast(&self, msg: FromDevice) {
        self.publish(msg);
    }

    fn signal(&self) -> bool {
        true
    }
}
