//! The status LEDs (see `openebus_device::leds` for what they show) and the
//! restart, which switches them off first, so they go dark cleanly. (A reset
//! returns all pins to their defaults before the boot ROM samples the
//! strapping pins, so an LED on a strapping pin cannot affect the boot.)

use core::sync::atomic::{AtomicBool, Ordering};

use embassy_time::{Duration, Instant, Ticker, Timer};
use esp_hal::gpio::{AnyPin, DriveMode, Output, OutputConfig};
use log::info;
use openebus_device::leds::{LedState, Leds, is_error};

use crate::{board, bus, config};

static BUS_ACTIVITY: AtomicBool = AtomicBool::new(false);
static NETWORK_ACTIVITY: AtomicBool = AtomicBool::new(false);
/// The station is connected (set by the main task).
pub static WIFI_CONNECTED: AtomicBool = AtomicBool::new(false);
/// The TX check failed (the adapter restarts shortly after).
pub static TX_FAILED: AtomicBool = AtomicBool::new(false);
/// A restart is pending: LEDs off.
static RESTARTING: AtomicBool = AtomicBool::new(false);

const UPDATE: Duration = Duration::from_millis(20);

/// Bus activity (a byte received, own sending).
pub fn bus_activity() {
    BUS_ACTIVITY.store(true, Ordering::Relaxed);
}

/// Network activity (HTTP request, WebSocket message).
pub fn network_activity() {
    NETWORK_ACTIVITY.store(true, Ordering::Relaxed);
}

/// Switches the LEDs off and restarts.
pub async fn restart() -> ! {
    info!("restarting");
    RESTARTING.store(true, Ordering::Relaxed);
    // the LED task switches them off within one update
    Timer::after(UPDATE * 3).await;
    esp_hal::system::software_reset()
}

fn output(pin: Option<AnyPin<'static>>) -> Option<Output<'static>> {
    let config = OutputConfig::default().with_drive_mode(if board::LED_OPEN_DRAIN {
        DriveMode::OpenDrain
    } else {
        DriveMode::PushPull
    });
    pin.map(|pin| Output::new(pin, board::LED_OFF, config))
}

fn take(flag: &AtomicBool) -> bool {
    let set = flag.load(Ordering::Relaxed);
    if set {
        flag.store(false, Ordering::Relaxed);
    }
    set
}

fn set(led: &mut Option<Output<'static>>, on: bool) {
    if let Some(led) = led {
        led.set_level(if on { board::LED_ON } else { board::LED_OFF });
    }
}

#[embassy_executor::task]
pub async fn run(
    bus_pin: Option<AnyPin<'static>>,
    network_pin: Option<AnyPin<'static>>,
    error_pin: Option<AnyPin<'static>>,
) {
    let (mut bus_led, mut network_led, mut error_led) =
        (output(bus_pin), output(network_pin), output(error_pin));
    let mut leds = Leds::new();
    let mut ticker = Ticker::every(UPDATE);
    loop {
        ticker.next().await;
        let now = Instant::now().as_millis();
        // load + store: no atomic swap on this target; a flash lost in the
        // gap between them does not matter
        if take(&BUS_ACTIVITY) {
            leds.bus_activity(now);
        }
        if take(&NETWORK_ACTIVITY) {
            leds.network_activity(now);
        }
        let state = if RESTARTING.load(Ordering::Relaxed) {
            LedState::default()
        } else {
            let tx_blocked = config::get().tx_enabled && bus::tx_rest_ok() == Some(false);
            let error = is_error(
                WIFI_CONNECTED.load(Ordering::Relaxed),
                bus::stats().0.signal,
                TX_FAILED.load(Ordering::Relaxed) || tx_blocked,
            );
            leds.state(now, error)
        };
        set(&mut bus_led, state.bus);
        set(&mut network_led, state.network);
        set(&mut error_led, state.error);
    }
}
