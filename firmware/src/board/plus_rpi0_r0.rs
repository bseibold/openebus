//! openebus plus as a Raspberry Pi Zero HAT (`hardware/plus-rpi0/`,
//! ESP32-C6-MINI-1), board revision r0 (not released yet). The standalone
//! `hardware/plus/` differs: eBUS on GPIO4/GPIO5, LEDs on GPIO1/6/7.
//! **UNTESTED**: written from the schematic, no board has been built yet.
//! For use on USB; the Pi's UART connection (UART0) is not supported yet.
//!
//! Pinout:
//!
//! | GPIO | Function                                                       |
//! |------|----------------------------------------------------------------|
//! | 2    | eBUS RX (isolator output; high = bus HIGH)                      |
//! | 3    | eBUS TX (isolator input; high = bus LOW; R41 holds it low)      |
//! | 6    | green LED, active high: bus activity                            |
//! | 7    | yellow LED, active high: network activity                       |
//! | 14   | red LED, active high: errors                                    |
//! | 0/1/4/5 | SPI flash U11, not populated: DO, CS, DI, CLK (unused)       |
//! | 9    | BOOT button (to ground, the chip's pull-up; strapping pin)      |
//! | 12/13| USB (serial/JTAG: console and log)                              |
//! | 16/17| UART0 to the Pi's GPIO15/14 (unused)                            |
//!
//! GPIO2 and GPIO3 are no strapping pins; both float at reset (input, no
//! pull), so R41 holds TX low until the firmware drives it.

use esp_hal::gpio::Level;

/// Board id in the firmware block (at most 15 bytes).
pub const ID: &str = "plus-rpi0-r0";

pub const NAME: &str = "openebus plus Pi Zero HAT r0 (ESP32-C6, untested board file)";

// Schematic: RX high = bus HIGH; TX high drives the transmitter's gate
// (through the isolator) and pulls the bus LOW, so the UART output is
// inverted, and R41's pull-down keeps the transmitter off.
pub const EBUS_RX_INVERTED: bool = false;
pub const EBUS_TX_INVERTED: bool = true;
// Not measured: the Shield v5's value.
pub const ARBITRATION_ADVANCE_US: u64 = 0;

/// The LEDs hang from their pins through a resistor to ground.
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
            ebus_rx: $p.GPIO2.into(),
            ebus_tx: $p.GPIO3.into(),
            led_bus: Some($p.GPIO6.into()),
            led_network: Some($p.GPIO7.into()),
            led_error: Some($p.GPIO14.into()),
            button: Some($p.GPIO9.into()),
        }
    };
}
