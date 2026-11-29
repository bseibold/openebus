//! eBUS Adapter C5 Shield (ESP32-C5; adapter.ebusd.eu path `/v6/`).
//! **UNTESTED**: written without the hardware, never run on a C5 adapter.
//!
//! Pinout (adapter.ebusd.eu `/v6/`):
//!
//! | GPIO | Function                                        |
//! |------|-------------------------------------------------|
//! | 25   | eBUS RX                                         |
//! | 26   | eBUS TX                                         |
//! | 24   | eBUS LED (green): bus activity                  |
//! | 11   | red LED (also TX on headers, UART0 TX): errors  |
//! | 27   | RGB LED (addressable): not used, no driver yet  |
//! | 28   | button (pull-up)                                |
//!
//! Where the values come from, and what is a guess:
//!
//! - Pins: from adapter.ebusd.eu.
//! - Polarity: assumed as on the v5 (both lines inverted). Not measured.
//! - Arbitration advance: a guess (0, as on the v5); the C5 runs at another
//!   clock, so this needs tuning on a bus.
//! - LEDs: a guess (active low, open-drain, as on the v5). If wrong, the LEDs
//!   stay dark (open-drain cannot drive high), nothing worse.
//!
//! Before enabling sending, follow "Getting the polarities right on a new
//! board" in `docs/development.md`.

use esp_hal::gpio::Level;

/// Board id in the firmware block (at most 15 bytes).
pub const ID: &str = "ebus-c5";

pub const NAME: &str = "eBUS Adapter C5 Shield (ESP32-C5, untested board file)";

// Polarity: assumed as on the v5, not measured (see above).
pub const EBUS_RX_INVERTED: bool = true;
pub const EBUS_TX_INVERTED: bool = true;

// Untuned: the v5 value. Tune with the arbitration delay statistics on the
// status page (target 4300…4360 µs).
pub const ARBITRATION_ADVANCE_US: u64 = 0;

/// Guess: as on the v5 (see above).
pub const LED_ON: Level = Level::Low;
pub const LED_OPEN_DRAIN: bool = true;
/// The button has its own pin (GPIO28).
pub const BUTTON_ON_BUS_LED: bool = false;

/// Builds the [`Board`](super::Board) from `esp_hal::init()`'s peripherals.
#[macro_export]
macro_rules! take_board {
    ($p:ident) => {
        $crate::board::Board {
            ebus_uart: $p.UART1.into(),
            ebus_rx: $p.GPIO25.into(),
            ebus_tx: $p.GPIO26.into(),
            led_bus: Some($p.GPIO24.into()),
            led_network: None,
            led_error: Some($p.GPIO11.into()),
            button: Some($p.GPIO28.into()),
        }
    };
}
