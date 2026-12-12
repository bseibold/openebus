//! openebus basic as a Raspberry Pi Zero HAT (`hardware/basic-rpi0/`,
//! ESP32-C3-WROOM-02), board revision r0 (not released yet). **UNTESTED**: written from the schematic, no board
//! has been built yet. For use on USB; the Pi's UART connection (UART0) is
//! not supported yet.
//!
//! Pinout:
//!
//! | GPIO | Function                                                       |
//! |------|----------------------------------------------------------------|
//! | 6    | eBUS RX (receive optocoupler; high = bus HIGH)                  |
//! | 8    | eBUS TX (transmit optocoupler's LED from +3V3; low = bus LOW; strapping pin, pull-up R27 keeps the transmitter off) |
//! | 10   | red LED, active high: errors                                    |
//! | 9    | BOOT button (to ground, the chip's pull-up; strapping pin)      |
//! | 18/19| USB (serial/JTAG: console and log)                              |
//! | 20/21| UART0 to the Pi's GPIO14/15 (unused)                            |
//! | 3/7/5/4 | SPI flash U11, not populated: CS, DO, CLK, DI (unused)       |
//!
//! The board has one LED only; it shows errors (blinking), so bus and
//! network activity are not shown.

use esp_hal::gpio::Level;

/// Board id in the firmware block (at most 15 bytes).
pub const ID: &str = "basic-rpi0-r0";

pub const NAME: &str = "openebus basic Pi Zero HAT r0 (ESP32-C3, untested board file)";

// Both lines in plain UART polarity (schematic): RX high = bus HIGH, TX low
// lights the transmit optocoupler and pulls the bus LOW.
pub const EBUS_RX_INVERTED: bool = false;
pub const EBUS_TX_INVERTED: bool = false;
// Not measured: the Shield v5's value.
pub const ARBITRATION_ADVANCE_US: u64 = 0;

/// The LED hangs from the pin through R33 to ground.
pub const LED_ON: Level = Level::High;
pub const LED_OPEN_DRAIN: bool = false;
/// The button has its own pin.
pub const BUTTON_ON_BUS_LED: bool = false;

/// Builds the [`Board`](super::Board) from `esp_hal::init()`'s peripherals.
#[macro_export]
macro_rules! take_board {
    ($p:ident) => {
        $crate::board::Board {
            ebus_uart: $p.UART1.into(),
            ebus_rx: $p.GPIO6.into(),
            ebus_tx: $p.GPIO8.into(),
            led_bus: None,
            led_network: None,
            led_error: Some($p.GPIO10.into()),
            button: Some($p.GPIO9.into()),
        }
    };
}
