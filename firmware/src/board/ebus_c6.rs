//! eBUS Adapter C6 Shield and C6 Stick (ESP32-C6). **UNTESTED**: written
//! without the hardware, never run on a C6 adapter.
//!
//! Pinout (adapter.ebusd.eu `/v5-c6/` and `/v5-c6/stick.html`; Shield and
//! Stick are the same for everything used here):
//!
//! | GPIO | Function                                                    |
//! |------|-------------------------------------------------------------|
//! | 14   | eBUS RX                                                     |
//! | 15   | eBUS TX                                                     |
//! | 16   | red LED (also TX on headers, UART0 TX): errors              |
//! | 23   | RGB LED (addressable): not used, no driver yet              |
//! | 9    | button (pull-up, strapping pin)                             |
//!
//! The green eBUS LED (PCB 2.36 and later) has no documented pin, so it is
//! not used.
//!
//! Where the values come from, and what is a guess:
//!
//! - Pins: from adapter.ebusd.eu.
//! - Polarity: assumed as on the v5 (both lines inverted). Not measured.
//! - Arbitration advance: a guess (0, as on the v5); needs tuning on a bus.
//! - LEDs: a guess (active low, open-drain, as on the v5; the red LED has the
//!   same 500 Ω resistor). If wrong, the LEDs stay dark (open-drain cannot
//!   drive high), nothing worse.
//!
//! Before enabling sending, follow "Getting the polarities right on a new
//! board" in `docs/development.md` (RX: `SYN` received; TX: "TX at rest" on
//! the status page; then the arbitration delay).

use esp_hal::gpio::Level;

/// Board id in the firmware block (at most 15 bytes).
pub const ID: &str = "ebus-c6";

pub const NAME: &str = "eBUS Adapter C6 Shield/Stick (ESP32-C6, untested board file)";

// Polarity: assumed as on the v5, not measured (see above).
pub const EBUS_RX_INVERTED: bool = true;
pub const EBUS_TX_INVERTED: bool = true;

// Untuned: the v5 value. Tune with the arbitration delay statistics on the
// status page (target 4300…4360 µs).
pub const ARBITRATION_ADVANCE_US: u64 = 0;

/// Guess: as on the v5 (see above).
pub const LED_ON: Level = Level::Low;
pub const LED_OPEN_DRAIN: bool = true;
/// The button has its own pin (GPIO9).
pub const BUTTON_ON_BUS_LED: bool = false;

/// Builds the [`Board`](super::Board) from `esp_hal::init()`'s peripherals.
#[macro_export]
macro_rules! take_board {
    ($p:ident) => {
        $crate::board::Board {
            ebus_uart: $p.UART1.into(),
            ebus_rx: $p.GPIO14.into(),
            ebus_tx: $p.GPIO15.into(),
            led_bus: None,
            led_network: None,
            led_error: Some($p.GPIO16.into()),
            button: Some($p.GPIO9.into()),
        }
    };
}
