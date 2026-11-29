//! What the status LEDs show.
//!
//! - bus LED: a short flash on bus activity (received bytes, own sending)
//! - network LED: a short flash on network activity (HTTP, WebSocket)
//! - error LED: blinks while something is wrong (no WiFi connection, no bus
//!   signal, failed TX check); the other two stay off meanwhile, because
//!   the colours mix through an enclosure

/// How long an activity flash lasts.
pub const FLASH_MS: u64 = 40;
/// Half period of the error blinking (on, then off).
pub const BLINK_MS: u64 = 500;

/// Which LEDs are on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LedState {
    pub bus: bool,
    pub network: bool,
    pub error: bool,
}

/// Remembers the last activity; [`Leds::state`] decides what to show.
#[derive(Debug, Default)]
pub struct Leds {
    bus_until: u64,
    network_until: u64,
}

impl Leds {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bus activity at `now_ms`.
    pub fn bus_activity(&mut self, now_ms: u64) {
        self.bus_until = now_ms + FLASH_MS;
    }

    /// Network activity at `now_ms`.
    pub fn network_activity(&mut self, now_ms: u64) {
        self.network_until = now_ms + FLASH_MS;
    }

    /// The LEDs at `now_ms`; `error`: something is wrong.
    pub fn state(&self, now_ms: u64, error: bool) -> LedState {
        if error {
            return LedState {
                error: (now_ms / BLINK_MS).is_multiple_of(2),
                ..LedState::default()
            };
        }
        LedState {
            bus: now_ms < self.bus_until,
            network: now_ms < self.network_until,
            error: false,
        }
    }
}

/// Half period of the network LED's blinking while a button login waits for
/// the press.
pub const PENDING_BLINK_MS: u64 = 250;

/// `state` with the button's feedback, which takes precedence:
/// - held long enough for the WiFi reset: only the error LED, steadily on
///   ("release now");
/// - held too long (cancelled): all off;
/// - a button login waits for the press: only the network LED, blinking
///   fast ("press now"; the error blinking pauses, the colours would mix).
pub fn with_button(
    state: LedState,
    now_ms: u64,
    hold: crate::button::Hold,
    login_pending: bool,
) -> LedState {
    use crate::button::Hold;
    match hold {
        Hold::WifiReset => LedState {
            error: true,
            ..LedState::default()
        },
        Hold::Cancelled => LedState::default(),
        Hold::Released | Hold::Pressed if login_pending => LedState {
            network: (now_ms / PENDING_BLINK_MS).is_multiple_of(2),
            ..LedState::default()
        },
        Hold::Released | Hold::Pressed => state,
    }
}

/// Whether the adapter is in an error state.
pub fn is_error(wifi_connected: bool, bus_signal: bool, tx_failed: bool) -> bool {
    !wifi_connected || !bus_signal || tx_failed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_flashes() {
        let mut leds = Leds::new();
        assert_eq!(leds.state(0, false), LedState::default());
        leds.bus_activity(100);
        let s = leds.state(110, false);
        assert!(s.bus && !s.network && !s.error);
        assert!(!leds.state(100 + FLASH_MS, false).bus);
        leds.network_activity(200);
        assert!(leds.state(210, false).network);
    }

    #[test]
    fn error_blinks_red_only() {
        let mut leds = Leds::new();
        leds.bus_activity(1000);
        leds.network_activity(1000);
        let on = leds.state(1010, true);
        assert_eq!(
            on,
            LedState {
                bus: false,
                network: false,
                error: true
            }
        );
        assert_eq!(leds.state(1010 + BLINK_MS, true), LedState::default());
        assert!(leds.state(1010 + 2 * BLINK_MS, true).error);
    }

    #[test]
    fn button_feedback() {
        use crate::button::Hold;
        let normal = LedState {
            bus: true,
            network: false,
            error: true,
        };
        assert_eq!(with_button(normal, 0, Hold::Released, false), normal);
        assert_eq!(with_button(normal, 0, Hold::Pressed, false), normal);
        let reset = with_button(normal, 0, Hold::WifiReset, true);
        assert!(reset.error && !reset.bus && !reset.network);
        assert_eq!(
            with_button(normal, 0, Hold::Cancelled, false),
            LedState::default()
        );
        let on = with_button(normal, 0, Hold::Released, true);
        assert!(on.network && !on.bus && !on.error);
        assert!(!with_button(normal, PENDING_BLINK_MS, Hold::Released, true).network);
    }

    #[test]
    fn error_conditions() {
        assert!(!is_error(true, true, false));
        assert!(is_error(false, true, false));
        assert!(is_error(true, false, false));
        assert!(is_error(true, true, true));
    }
}
