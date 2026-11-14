//! eBUS Adapter Shield v5 (ESP32-C3).
//!
//! Pinout:
//!
//! | GPIO | Function                                   |
//! |------|--------------------------------------------|
//! | 7    | eBUS RX                                    |
//! | 10   | eBUS TX                                    |
//! | 9    | button + blue LED (pull-up, strapping pin) |
//! | 20   | green LED (also RX on headers)             |
//! | 21   | red LED (also TX on headers)               |
//! | 18/19| USB (serial/JTAG, used for logging)        |

use esp_hal::gpio::Level;

pub const NAME: &str = "eBUS Adapter Shield v5 (ESP32-C3)";

// TODO(verify on hardware): signal polarity of the eBUS transceiver.
// With the wrong setting, no SYN (0xAA) symbols will be decoded.
pub const EBUS_RX_INVERTED: bool = false;
pub const EBUS_TX_INVERTED: bool = false;

// TODO(verify on hardware): signal delays of the transceiver (§10.9) plus UART
// TX start latency. The address is written this much earlier than tZmin after
// the received SYN start edge; tune with the arbitration delay statistics on
// the status page (target: 4300…4360 µs).
pub const ARBITRATION_ADVANCE_US: u64 = 0;

// TODO(verify on hardware): LED polarity.
pub const LED_ON: Level = Level::High;

/// Builds the [`Board`](super::Board) from `esp_hal::init()`'s peripherals.
///
/// A macro (instead of a function) so that only the used fields are moved out
/// of the peripherals, leaving the rest (WIFI, TIMG0, ...) available.
#[macro_export]
macro_rules! take_board {
    ($p:ident) => {
        $crate::board::Board {
            ebus_uart: $p.UART1.into(),
            ebus_rx: $p.GPIO7.into(),
            ebus_tx: $p.GPIO10.into(),
            led_rx: Some($p.GPIO20.into()),
            led_tx: Some($p.GPIO21.into()),
        }
    };
}
