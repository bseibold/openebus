//! MQTT client (standalone adapter): publishes the decoded values to a
//! broker, in the daemon's topic layout with Home Assistant discovery. The
//! settings, the status and the client itself (one connection, MQTT 3.1.1,
//! publish only, TLS 1.3 with an optional CA certificate check, QoS 0
//! retained values, the status topic as last will, backoff) are
//! `openebus_device::mqtt::Client` on the HAL; here: the instance, the
//! build's constants and the task.
//!
//! The connection is [`crate::hal::Net`] (TCP or TLS; the certificate check
//! is `crate::tls`). Settings are JSON in NVS (`oe_mqtt`), the CA certificate
//! is DER (`oe_mqtt_ca`); a change reconnects.

use embassy_net::Stack;
use openebus_device::mqtt::{Client, Config};

use crate::hal::{Esp, Net};

pub use openebus_device::mqtt::SetError;

/// TCP buffers of a session: the broker only sends small packets, a publish
/// of a value burst is a few KB.
const RX_BUF: usize = 512;
const TX_BUF: usize = 2048;

static CLIENT: Client = Client::new(Config {
    origin_name: "openebus-adapter",
    origin_version: crate::FULL_VERSION,
});

/// The client, for the device (`openebus_device::device`).
pub fn client() -> &'static Client {
    &CLIENT
}

/// Loads the settings from NVS.
pub async fn load() {
    CLIENT.load(&Esp).await;
}

/// Keeps the connection to the broker while MQTT is enabled.
#[embassy_executor::task]
pub async fn run(stack: Stack<'static>, mac: [u8; 6]) {
    CLIENT
        .run(
            &Esp,
            || Net::with_buffers(stack, RX_BUF, TX_BUF),
            crate::defs::store(),
            crate::values::store(),
            mac,
        )
        .await
}
