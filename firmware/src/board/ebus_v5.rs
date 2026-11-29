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
//! | 18/19| USB (serial/JTAG: console and log)                       |
//!
//! The LEDs are active low. They are driven open-drain: "on" pulls the pin
//! low, "off" releases it, so pressing the button (GPIO9 to ground) never
//! shorts a driven output.

use esp_hal::gpio::Level;

/// Board id in the firmware block (at most 15 bytes).
pub const ID: &str = "ebus-v5";

pub const NAME: &str = "eBUS Adapter Shield v5 (ESP32-C3)";

// Signal polarity of the eBUS transceiver: both lines are inverted on this
// board (GPIO7 low = bus HIGH; GPIO10 high pulls the bus LOW). Verified on
// hardware (receiving, transmit check and sending work).
pub const EBUS_RX_INVERTED: bool = true;
pub const EBUS_TX_INVERTED: bool = true;

// Signal delays of the transceiver (§10.9) plus UART TX start latency: the
// address is written this much earlier than tZmin after the received SYN
// start edge. Tuned with the arbitration delay statistics on the status page
// (target 4300…4360 µs; measured 4321 µs with 0 on this board).
pub const ARBITRATION_ADVANCE_US: u64 = 0;

/// LEDs light at low level (verified on hardware).
pub const LED_ON: Level = Level::Low;
/// Drive the LEDs open-drain (see the module documentation).
pub const LED_OPEN_DRAIN: bool = true;
/// The button pulls the blue LED's pin (GPIO9) low and could be read while
/// the LED is released. Off: on a real Shield v5 with bus traffic the
/// released pin still read low (the LED had just pulled it low), so the
/// firmware saw a long press followed by a release and reset the WiFi. Until
/// reading it is verified on the board, the v5 has no button (the console
/// does what the button would).
pub const BUTTON_ON_BUS_LED: bool = false;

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
            button: None,
        }
    };
}
