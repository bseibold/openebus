//! Board support: everything that differs between adapter hardware.
//!
//! Each board lives in its own module and provides:
//! - the constants `ID` (firmware block), `NAME`, `EBUS_RX_INVERTED`, `EBUS_TX_INVERTED`,
//!   `ARBITRATION_ADVANCE_US`, `LED_ON`, `LED_OPEN_DRAIN`, `BUTTON_ON_BUS_LED`
//! - a `take_board!(peripherals)` macro building a [`Board`] from the pins it uses
//!
//! The rest of the firmware only uses [`Board`] and these constants, so a new
//! board (also on a different ESP32 variant) needs no changes elsewhere.

use esp_hal::gpio::{AnyPin, Level};
use esp_hal::uart::AnyUart;

/// The hardware resources used by the eBUS side of the firmware.
pub struct Board<'d> {
    /// UART connected to the eBUS transceiver.
    pub ebus_uart: AnyUart<'d>,
    /// eBUS receive line (bus → ESP).
    pub ebus_rx: AnyPin<'d>,
    /// eBUS transmit line (ESP → bus).
    pub ebus_tx: AnyPin<'d>,
    /// LED flashing on bus activity, if present.
    pub led_bus: Option<AnyPin<'d>>,
    /// LED flashing on network activity, if present.
    pub led_network: Option<AnyPin<'d>>,
    /// LED blinking on errors, if present.
    pub led_error: Option<AnyPin<'d>>,
    /// Push button on its own pin (pressed = low, pulled up), if present.
    /// A button on the bus LED's pin is `None` here, see
    /// `BUTTON_ON_BUS_LED`.
    pub button: Option<AnyPin<'d>>,
}

/// The level the board's TX line rests at with the pin unconfigured (its pull
/// resistor keeps the transmitter off): high switches the transmitter on
/// exactly when the UART output is inverted.
pub const TX_OFF_LEVEL: Level = if EBUS_TX_INVERTED {
    Level::Low
} else {
    Level::High
};

/// The output level that switches an LED off.
pub const LED_OFF: Level = match LED_ON {
    Level::High => Level::Low,
    Level::Low => Level::High,
};

#[cfg(feature = "board-ebus-v5")]
mod ebus_v5;
#[cfg(feature = "board-ebus-v5")]
pub use ebus_v5::*;

// Untested: written from adapter.ebusd.eu without the hardware (see the
// module docs and docs/development.md).
#[cfg(feature = "board-ebus-c6")]
mod ebus_c6;
#[cfg(feature = "board-ebus-c6")]
pub use ebus_c6::*;

#[cfg(feature = "board-ebus-c5")]
mod ebus_c5;
#[cfg(feature = "board-ebus-c5")]
pub use ebus_c5::*;

// ESP32-C3 development boards (XIAO and the like), for development.
#[cfg(feature = "board-devkit-c3")]
mod devkit_c3;
#[cfg(feature = "board-devkit-c3")]
pub use devkit_c3::*;

// ESP32-C6 development boards (DevKitC-1 and the like), for development.
#[cfg(feature = "board-devkit-c6")]
mod devkit_c6;
#[cfg(feature = "board-devkit-c6")]
pub use devkit_c6::*;

// openebus adapters (hardware/), untested: written from the schematics,
// for use on USB. -r<n>: the board revision (r0: not released yet).
#[cfg(feature = "board-basic-rpi0-r0")]
mod basic_rpi0_r0;
#[cfg(feature = "board-basic-rpi0-r0")]
pub use basic_rpi0_r0::*;

#[cfg(feature = "board-plus-rpi0-r0")]
mod plus_rpi0_r0;
#[cfg(feature = "board-plus-rpi0-r0")]
pub use plus_rpi0_r0::*;

#[cfg(not(any(
    feature = "board-ebus-v5",
    feature = "board-ebus-c6",
    feature = "board-ebus-c5",
    feature = "board-devkit-c3",
    feature = "board-devkit-c6",
    feature = "board-basic-rpi0-r0",
    feature = "board-plus-rpi0-r0"
)))]
compile_error!("No board selected: enable exactly one `board-*` feature.");
