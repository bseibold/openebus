//! eBUS Adapter Shield v5 (ESP32-C3).
//!
//! Pinout:
//!
//! | GPIO | Function                                   |
//! |------|--------------------------------------------|
//! | 7    | eBUS RX                                    |
//! | 10   | eBUS TX                                    |
//! | 9    | button + blue LED (pull-up, strapping pin): bus activity |
//! | 20   | green LED (also RX on headers): network activity         |
//! | 21   | red LED (also TX on headers): errors                     |
//!
//! The LEDs are active low. They are driven open-drain: "on" pulls the pin
//! low, "off" releases it, so pressing the button (GPIO9 to ground) never
//! shorts a driven output.
//! | 18/19| USB (serial/JTAG, used for logging)        |

use esp_hal::gpio::Level;

pub const NAME: &str = "eBUS Adapter Shield v5 (ESP32-C3)";

// Signal polarity of the eBUS transceiver: both lines are inverted on this
// board (GPIO7 low = bus HIGH; GPIO10 high pulls the bus LOW). Not yet
// verified with this firmware: with the wrong setting, no SYN (0xAA) symbols
// are decoded.
pub const EBUS_RX_INVERTED: bool = true;
pub const EBUS_TX_INVERTED: bool = true;

// TODO(verify on hardware): signal delays of the transceiver (§10.9) plus UART
// TX start latency. The address is written this much earlier than tZmin after
// the received SYN start edge; tune with the arbitration delay statistics on
// the status page (target: 4300…4360 µs).
pub const ARBITRATION_ADVANCE_US: u64 = 0;

/// LEDs light at low level (verified on hardware).
pub const LED_ON: Level = Level::Low;
/// Drive the LEDs open-drain (see the module documentation).
pub const LED_OPEN_DRAIN: bool = true;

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
            led_bus: Some($p.GPIO9.into()),
            led_network: Some($p.GPIO20.into()),
            led_error: Some($p.GPIO21.into()),
        }
    };
}
