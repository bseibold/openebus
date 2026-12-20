//! The simulated eBUS as the WebSocket sessions see it ([`Bus`]): a
//! broadcast of the events (telegrams, settings), a mailbox for the results
//! of each connection and the queue of send requests, which the simulated
//! driver ([`crate::sim::Sim::driver`]) answers. Also the counters of the
//! status page.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use openebus_api::FromDevice;
use openebus_device::api::SendRequest;
use openebus_device::driver::DriverStats;
use openebus_device::status::Losses;
use openebus_device::ws::{Bus, BusSession, Incoming, OpenError, PENDING_PER_CLIENT};
use tokio::sync::{broadcast, mpsc};

/// Events a session may fall behind before it misses some (as the
/// adapter's ring).
const EVENT_RING: usize = 32;
/// Send requests waiting (as the adapter's queue).
const REQUEST_QUEUE: usize = 8;
/// Simultaneous WebSocket API clients (as the adapter).
pub const MAX_API_CLIENTS: usize = 5;

struct Shared {
    events: broadcast::Sender<FromDevice>,
    mailboxes: RefCell<HashMap<u32, mpsc::Sender<FromDevice>>>,
    requests: mpsc::Sender<SendRequest>,
    requests_rx: RefCell<Option<mpsc::Receiver<SendRequest>>>,
    stats: Cell<DriverStats>,
    losses: Cell<Losses>,
}

/// The bus; cheap to clone.
#[derive(Clone)]
pub struct SimBus(Rc<Shared>);

impl SimBus {
    pub fn new() -> Self {
        let (events, _) = broadcast::channel(EVENT_RING);
        let (requests, requests_rx) = mpsc::channel(REQUEST_QUEUE);
        Self(Rc::new(Shared {
            events,
            mailboxes: RefCell::new(HashMap::new()),
            requests,
            requests_rx: RefCell::new(Some(requests_rx)),
            stats: Cell::new(DriverStats::ZERO),
            losses: Cell::new(Losses::default()),
        }))
    }

    /// The queue of requests, for the driver (once per boot).
    pub fn take_requests(&self) -> Option<mpsc::Receiver<SendRequest>> {
        self.0.requests_rx.borrow_mut().take()
    }

    /// Publishes to one connection (`to`) or all; a message for a
    /// connection that has gone is dropped.
    pub fn publish(&self, to: Option<u32>, msg: FromDevice) {
        match to {
            None => {
                let _ = self.0.events.send(msg);
            }
            Some(conn) => {
                if let Some(mailbox) = self.0.mailboxes.borrow().get(&conn) {
                    let _ = mailbox.try_send(msg);
                }
            }
        }
    }

    pub fn stats(&self) -> DriverStats {
        self.0.stats.get()
    }

    pub fn update_stats(&self, f: impl FnOnce(&mut DriverStats)) {
        let mut stats = self.0.stats.get();
        f(&mut stats);
        self.0.stats.set(stats);
    }

    pub fn losses(&self) -> Losses {
        self.0.losses.get()
    }
}

impl Default for SimBus {
    fn default() -> Self {
        Self::new()
    }
}

/// One connection's subscription and mailbox.
pub struct Session {
    bus: SimBus,
    conn: u32,
    events: broadcast::Receiver<FromDevice>,
    mailbox: mpsc::Receiver<FromDevice>,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.bus.0.mailboxes.borrow_mut().remove(&self.conn);
    }
}

impl BusSession for Session {
    async fn next(&mut self) -> Incoming {
        tokio::select! {
            biased;
            event = self.events.recv() => match event {
                Ok(msg) => Incoming::Event(msg),
                Err(broadcast::error::RecvError::Lagged(n)) => {
                    let events = u32::try_from(n).unwrap_or(u32::MAX);
                    let shared = &self.bus.0;
                    let mut losses = shared.losses.get();
                    losses.api_missed = losses.api_missed.wrapping_add(events);
                    shared.losses.set(losses);
                    Incoming::Missed(events)
                }
                Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
            },
            result = self.mailbox.recv() => match result {
                Some(msg) => Incoming::Result(msg),
                None => std::future::pending().await,
            },
        }
    }
}

impl Bus for SimBus {
    type Session = Session;
    const MAX_CLIENTS: usize = MAX_API_CLIENTS;

    fn open(&self, conn: u32) -> Result<Session, OpenError> {
        let (sender, mailbox) = mpsc::channel(PENDING_PER_CLIENT);
        self.0.mailboxes.borrow_mut().insert(conn, sender);
        Ok(Session {
            bus: self.clone(),
            conn,
            events: self.0.events.subscribe(),
            mailbox,
        })
    }

    fn request(&self, request: SendRequest) -> bool {
        self.0.requests.try_send(request).is_ok()
    }

    fn broadcast(&self, msg: FromDevice) {
        self.publish(None, msg);
    }

    fn signal(&self) -> bool {
        self.0.stats.get().signal
    }
}
