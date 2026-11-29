//! The status LEDs (see `openebus_device::leds` for what they show), the
//! push button (`openebus_device::button`), and the restart, which switches
//! the LEDs off first, so they go dark cleanly. (A reset returns all pins to
//! their defaults before the boot ROM samples the strapping pins, so an LED
//! on a strapping pin cannot affect the boot.)
//!
//! A button on the bus LED's pin (`board::BUTTON_ON_BUS_LED`, the v5) is
//! read in every update: the LED is released for a moment, so the pin
//! follows the button (pressed pulls it low).

use core::cell::Cell;
use core::sync::atomic::{AtomicBool, Ordering};

use embassy_time::{Duration, Instant, Ticker, Timer};
use esp_hal::gpio::{AnyPin, DriveMode, Flex, Input, InputConfig, OutputConfig, Pull};
use log::{info, warn};
use openebus_device::button::{Action, Button};
use openebus_device::leds::{LedState, Leds, is_error, with_button};
use openebus_device::ota::OtaError;

use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;

use crate::{auth, board, bus, config, wifi};

static BUS_ACTIVITY: AtomicBool = AtomicBool::new(false);
static NETWORK_ACTIVITY: AtomicBool = AtomicBool::new(false);
/// The station is connected (set by the main task).
pub static WIFI_CONNECTED: AtomicBool = AtomicBool::new(false);
/// The TX check failed (the adapter restarts shortly after).
pub static TX_FAILED: AtomicBool = AtomicBool::new(false);
/// A restart is pending: LEDs off.
static RESTARTING: AtomicBool = AtomicBool::new(false);
/// The board has a button (set when [`run`] starts).
static HAS_BUTTON: AtomicBool = AtomicBool::new(false);
/// Something (an upload, a new owner key) waits for the owner's press
/// ([`ConfirmButton`]) until this time (ms since boot).
static CONFIRM_WAITING_UNTIL: critical_section::Mutex<Cell<Option<u64>>> =
    critical_section::Mutex::new(Cell::new(None));
static CONFIRM_PRESSED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// How long a confirmation waits for the press
/// (`openebus_device::ota::CONFIRM_LINE` says the same).
pub const CONFIRM_TIME: Duration = Duration::from_secs(60);

/// Whether the board has a button the firmware reads (known once [`run`]
/// started, right after boot).
pub fn has_button() -> bool {
    HAS_BUTTON.load(Ordering::Relaxed)
}

/// Milliseconds a confirmation still waits for the press, if one does.
pub fn confirm_waiting_ms() -> Option<u64> {
    let now = Instant::now().as_millis();
    critical_section::with(|cs| CONFIRM_WAITING_UNTIL.borrow(cs).get())
        .filter(|&until| until > now)
        .map(|until| until - now)
}

/// The button confirms something done over the network that needs the
/// owner at the device: installing firmware not signed by a trusted key
/// (`openebus_device::ota::Confirm`), trusting a new owner key. A short
/// press within [`CONFIRM_TIME`]; the green LED blinks meanwhile (if the
/// board has one). The button confirms one thing at a time: the claim fails
/// while a button login or another confirmation waits for its press, and a
/// button login cannot start while a confirmation waits
/// (`auth::start_button`), so a press never confirms something else than
/// what its owner started.
pub struct ConfirmButton {
    /// What the press does, for the log.
    pub what: &'static str,
}

impl openebus_device::ota::Confirm for ConfirmButton {
    fn claim(&mut self) -> Result<(), OtaError> {
        if !HAS_BUTTON.load(Ordering::Relaxed) {
            warn!("no button to confirm with: {}", self.what);
            return Err(OtaError::NotConfirmed);
        }
        // check and reserve in one step (no await, no other task between)
        if auth::button_pending_ms().is_some() || confirm_waiting_ms().is_some() {
            warn!("the button is waiting for something else: {}", self.what);
            return Err(OtaError::ButtonBusy);
        }
        CONFIRM_PRESSED.reset();
        let until = Instant::now().as_millis() + CONFIRM_TIME.as_millis();
        critical_section::with(|cs| CONFIRM_WAITING_UNTIL.borrow(cs).set(Some(until)));
        Ok(())
    }

    async fn wait(self) -> Result<(), OtaError> {
        warn!(
            "press the button within {} s to {}",
            CONFIRM_TIME.as_secs(),
            self.what
        );
        let pressed = embassy_time::with_timeout(CONFIRM_TIME, CONFIRM_PRESSED.wait())
            .await
            .is_ok();
        critical_section::with(|cs| CONFIRM_WAITING_UNTIL.borrow(cs).set(None));
        if pressed {
            info!("confirmed with the button: {}", self.what);
            Ok(())
        } else {
            warn!("not confirmed with the button in time: {}", self.what);
            Err(OtaError::NotConfirmed)
        }
    }
}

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

/// An LED pin, also readable if `input` (the button on the bus LED's pin).
fn output(pin: Option<AnyPin<'static>>, input: bool) -> Option<Flex<'static>> {
    let config = OutputConfig::default().with_drive_mode(if board::LED_OPEN_DRAIN {
        DriveMode::OpenDrain
    } else {
        DriveMode::PushPull
    });
    pin.map(|pin| {
        let mut pin = Flex::new(pin);
        pin.apply_output_config(&config);
        pin.set_level(board::LED_OFF);
        pin.set_output_enable(true);
        if input {
            // pulled up by the chip: the released pin must go high again after
            // the LED pulled it low (on the Shield v5 it stayed low without,
            // which read as a held button)
            pin.apply_input_config(&InputConfig::default().with_pull(Pull::Up));
            pin.set_input_enable(true);
        }
        pin
    })
}

/// How long the released bus LED pin needs to follow the button.
const BUTTON_SETTLE_US: u64 = 50;

fn take(flag: &AtomicBool) -> bool {
    let set = flag.load(Ordering::Relaxed);
    if set {
        flag.store(false, Ordering::Relaxed);
    }
    set
}

fn set(led: &mut Option<Flex<'static>>, on: bool) {
    if let Some(led) = led {
        led.set_level(if on { board::LED_ON } else { board::LED_OFF });
    }
}

#[embassy_executor::task]
pub async fn run(
    bus_pin: Option<AnyPin<'static>>,
    network_pin: Option<AnyPin<'static>>,
    error_pin: Option<AnyPin<'static>>,
    button_pin: Option<AnyPin<'static>>,
) {
    let (mut bus_led, mut network_led, mut error_led) = (
        output(bus_pin, board::BUTTON_ON_BUS_LED),
        output(network_pin, false),
        output(error_pin, false),
    );
    let button_input =
        button_pin.map(|pin| Input::new(pin, InputConfig::default().with_pull(Pull::Up)));
    let has_button = button_input.is_some() || (board::BUTTON_ON_BUS_LED && bus_led.is_some());
    HAS_BUTTON.store(has_button, Ordering::Relaxed);
    let mut button = Button::new();
    let mut leds = Leds::new();
    let mut ticker = Ticker::every(UPDATE);
    loop {
        ticker.next().await;
        let now = Instant::now().as_millis();

        if has_button {
            let pressed = match (&button_input, &mut bus_led) {
                (Some(input), _) => input.is_low(),
                (None, Some(led)) => {
                    led.set_level(board::LED_OFF);
                    Timer::after_micros(BUTTON_SETTLE_US).await;
                    led.is_low()
                }
                (None, None) => false,
            };
            let mut action = button.sample(now, pressed);
            if cfg!(feature = "test-button-log-only")
                && let Some(a) = action.take()
            {
                info!("button: {a:?} (test-button-log-only: not done)");
            }
            match action {
                Some(Action::Confirm) if confirm_waiting_ms().is_some() => {
                    CONFIRM_PRESSED.signal(())
                }
                Some(Action::Confirm) => auth::press(),
                Some(Action::WifiReset) => {
                    wifi_reset(&mut [&mut bus_led, &mut network_led, &mut error_led]).await
                }
                None => {}
            }
        }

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
            with_button(
                leds.state(now, error),
                now,
                button.hold(now),
                auth::button_pending_ms().is_some() || confirm_waiting_ms().is_some(),
            )
        };
        set(&mut bus_led, state.bus);
        set(&mut network_led, state.network);
        set(&mut error_led, state.error);
    }
}

/// The button asked for a WiFi reset: forget the network and restart into
/// the setup access point (not during a firmware trial, which a restart
/// would end).
async fn wifi_reset(leds: &mut [&mut Option<Flex<'static>>]) {
    if let Some(secs) = crate::rollback::trial_remaining() {
        warn!(
            "button: WiFi reset refused: {}",
            crate::rollback::trial_refusal(secs)
        );
        return;
    }
    warn!("button: WiFi reset");
    if let Err(e) = wifi::forget().await {
        warn!("button: WiFi reset failed: {e}");
        return;
    }
    // this task drives the LEDs: off here, then restart
    RESTARTING.store(true, Ordering::Relaxed);
    for led in leds.iter_mut() {
        set(led, false);
    }
    info!("restarting into the setup access point");
    Timer::after(UPDATE * 3).await;
    esp_hal::system::software_reset()
}
