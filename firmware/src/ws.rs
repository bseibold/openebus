//! The WebSocket API (`GET /ws`): the session is
//! `openebus_device::ws`; here its [`Bus`] on the embassy channels of
//! `crate::bus` and its [`Host`] on the adapter's login and settings.

use embassy_futures::select::{Either, select};
use embassy_sync::pubsub::WaitResult;
use embassy_time::{Instant, Timer};
use openebus_api::auth::Challenge;
use openebus_api::{Config, ConfigUpdate, ErrorCode, FromDevice};
use openebus_device::api::SendRequest;
use openebus_device::session;
use openebus_device::ws::{Bus, BusSession, Host, Incoming, OpenError, State};

use crate::http::Firmware;
use crate::{auth, board, bus, config};

/// The open sessions and the time of the last send.
pub static STATE: State = State::new();

/// Uptime (seconds) when a WebSocket client last sent on the bus.
pub fn last_client_send_secs() -> Option<u64> {
    STATE.last_client_send_secs()
}

/// The eBUS: [`bus::EVENTS`], the mailboxes and [`bus::REQUESTS`].
pub struct FirmwareBus;

/// A session's subscription and mailbox.
pub struct Session {
    events: bus::EventSubscriber,
    mailbox: &'static bus::Mailbox,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.mailbox.release();
    }
}

impl BusSession for Session {
    async fn next(&mut self) -> Incoming {
        match select(self.events.next_message(), self.mailbox.receive()).await {
            Either::First(WaitResult::Message(msg)) => Incoming::Event(msg),
            Either::First(WaitResult::Lagged(n)) => {
                // a slow client (or a busy adapter): count
                let events = u32::try_from(n).unwrap_or(u32::MAX);
                bus::count_loss(|l| l.api_missed = l.api_missed.wrapping_add(events));
                Incoming::Missed(events)
            }
            Either::Second(result) => Incoming::Result(result),
        }
    }
}

impl Bus for FirmwareBus {
    type Session = Session;
    const MAX_CLIENTS: usize = bus::MAX_API_CLIENTS;

    fn open(&self, conn: u32) -> Result<Session, OpenError> {
        let events = bus::EVENTS
            .subscriber()
            .map_err(|_| OpenError::Subscribers)?;
        let mailbox = bus::Mailbox::claim(conn).ok_or(OpenError::Mailbox)?;
        Ok(Session { events, mailbox })
    }

    fn request(&self, request: SendRequest) -> bool {
        bus::REQUESTS.try_send(request).is_ok()
    }

    fn broadcast(&self, msg: FromDevice) {
        bus::publish(None, msg);
    }

    fn signal(&self) -> bool {
        bus::stats().0.signal
    }
}

impl Host for Firmware {
    fn identity(&self) -> (&str, &str) {
        (crate::FULL_VERSION, board::NAME)
    }

    fn activity(&self) {
        crate::leds::network_activity();
    }

    fn now_ms(&self) -> u64 {
        Instant::now().as_millis()
    }

    async fn sleep_ms(&self, ms: u64) {
        Timer::after_millis(ms).await;
    }

    fn config(&self) -> Config {
        config::get()
    }

    async fn set_config(&self, update: &ConfigUpdate) -> Result<Config, ErrorCode> {
        config::update(update).await
    }

    fn password_set(&self) -> bool {
        auth::password_set()
    }

    fn session_active(&self, id: &session::Id) -> bool {
        auth::session_active(id)
    }

    fn challenge(&self) -> Option<Challenge> {
        auth::challenge()
    }

    async fn check_plain(&self, password: &str) -> bool {
        auth::check_plain(password).await
    }

    async fn check_proof(&self, nonce: &str, proof: &str) -> bool {
        auth::check_proof(nonce, proof).await
    }
}
