//! ESP32-C6 development boards (tested: Espressif ESP32-C6-DevKitC-1) for
//! developing and testing the firmware without an adapter: the eBUS pins of
//! the Shield v5 (GPIO7 RX, GPIO10 TX, for a transceiver wired like there, or
//! nothing with `test-replay`), no LEDs, and the BOOT button (GPIO9 to
//! ground) as the push button, read directly: it has no LED on its pin.
//!
//! On the DevKitC-1 these pins are free: the USB-UART bridge uses GPIO16/17
//! (UART0), the native USB port GPIO12/13, and the RGB LED (addressable, not
//! driven, so no network LED) GPIO8.
//!
//! GPIO9 is a strapping pin: held while the board powers up, the chip starts
//! in download mode.

use esp_hal::gpio::Level;

/// Board id in the firmware block (at most 15 bytes).
pub const ID: &str = "devkit-c6";

pub const NAME: &str = "ESP32-C6 development board";

// as the Shield v5, for a transceiver wired like there
pub const EBUS_RX_INVERTED: bool = true;
pub const EBUS_TX_INVERTED: bool = true;
pub const ARBITRATION_ADVANCE_US: u64 = 0;

/// No LEDs; these only matter for boards with LEDs.
pub const LED_ON: Level = Level::Low;
pub const LED_OPEN_DRAIN: bool = true;
/// The button has its own pin (no bus LED).
pub const BUTTON_ON_BUS_LED: bool = false;

/// Builds the [`Board`](super::Board) from `esp_hal::init()`'s peripherals.
#[macro_export]
macro_rules! take_board {
    ($p:ident) => {
        $crate::board::Board {
            ebus_uart: $p.UART1.into(),
            ebus_rx: $p.GPIO7.into(),
            ebus_tx: $p.GPIO10.into(),
            led_bus: None,
            led_network: None,
            led_error: None,
            button: Some($p.GPIO9.into()),
        }
    };
}
