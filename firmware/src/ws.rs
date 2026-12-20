//! The WebSocket API (`GET /ws`): the session is
//! `openebus_device::ws`; here its [`Bus`] on the embassy channels of
//! `crate::bus` (its host is the generic device).

use embassy_futures::select::{Either, select};
use embassy_sync::pubsub::WaitResult;
use openebus_api::FromDevice;
use openebus_device::api::SendRequest;
use openebus_device::ws::{Bus, BusSession, Incoming, OpenError, State};

use crate::bus;

/// The open sessions and the time of the last send.
pub static STATE: State = State::new();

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
