//! The push button: what a press means, from samples of the pin.
//!
//! | Press | Action |
//! |---|---|
//! | short (up to [`SHORT_MAX_MS`]) | [`Action::Confirm`]: confirms a waiting button login (`crate::session`) |
//! | released after [`WIFI_RESET_MS`] | [`Action::WifiReset`]: forget the network |
//! | anything else (between short and the WiFi reset, or held past [`CANCEL_MS`]) | nothing |
//!
//! The action happens on release, so a press held too long can still be
//! cancelled by holding on. Presses shorter than [`DEBOUNCE_MS`] are noise.

/// Samples must agree this long before a change of the level counts.
pub const DEBOUNCE_MS: u64 = 40;
/// Longest short press.
pub const SHORT_MAX_MS: u64 = 3_000;
/// Hold at least this long for the WiFi reset.
pub const WIFI_RESET_MS: u64 = 10_000;
/// Held this long, the press does nothing (cancelled, or a stuck button).
pub const CANCEL_MS: u64 = 20_000;

/// What a press asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Confirm,
    WifiReset,
}

/// What the button is doing now, for the LEDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// Not pressed.
    Released,
    /// Pressed, releasing now does nothing yet or would be a short press.
    Pressed,
    /// Held long enough: releasing now resets the WiFi.
    WifiReset,
    /// Held too long: releasing does nothing.
    Cancelled,
}

/// Debounces the samples and measures the presses.
#[derive(Debug, Default)]
pub struct Button {
    /// Debounced state.
    pressed: bool,
    /// Since when the debounced state is pressed.
    pressed_since: u64,
    /// A raw sample that differs from the debounced state, since when.
    changing_since: Option<u64>,
}

impl Button {
    pub fn new() -> Self {
        Self::default()
    }

    /// A sample of the pin at `now_ms` (`true`: pressed). Returns the action
    /// of a press that just ended.
    pub fn sample(&mut self, now_ms: u64, pressed: bool) -> Option<Action> {
        if pressed == self.pressed {
            self.changing_since = None;
            return None;
        }
        let since = *self.changing_since.get_or_insert(now_ms);
        if now_ms - since < DEBOUNCE_MS {
            return None;
        }
        self.changing_since = None;
        self.pressed = pressed;
        if pressed {
            // the press began when the level first changed
            self.pressed_since = since;
            return None;
        }
        // released at `since`
        let held = since - self.pressed_since;
        if held <= SHORT_MAX_MS {
            Some(Action::Confirm)
        } else if (WIFI_RESET_MS..CANCEL_MS).contains(&held) {
            Some(Action::WifiReset)
        } else {
            None
        }
    }

    /// What releasing now would do, at `now_ms`.
    pub fn hold(&self, now_ms: u64) -> Hold {
        if !self.pressed {
            return Hold::Released;
        }
        let held = now_ms - self.pressed_since;
        if held >= CANCEL_MS {
            Hold::Cancelled
        } else if held >= WIFI_RESET_MS {
            Hold::WifiReset
        } else {
            Hold::Pressed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds samples every 20 ms: pressed from `down` to `up` (ms); returns
    /// the actions with their time.
    fn press(down: u64, up: u64, until: u64) -> alloc::vec::Vec<(u64, Action)> {
        let mut b = Button::new();
        let mut out = alloc::vec::Vec::new();
        let mut t = 0;
        while t <= until {
            if let Some(a) = b.sample(t, (down..up).contains(&t)) {
                out.push((t, a));
            }
            t += 20;
        }
        out
    }

    #[test]
    fn short_press_confirms() {
        assert_eq!(press(100, 400, 1000), [(440, Action::Confirm)]);
        assert_eq!(press(100, 3_100, 4000).len(), 1);
    }

    #[test]
    fn bounces_are_ignored() {
        // 20 ms glitches: never stable for the debounce time
        let mut b = Button::new();
        for t in (0..2000).step_by(20) {
            assert_eq!(b.sample(t, (t / 20) % 2 == 0), None);
        }
        assert_eq!(b.hold(2000), Hold::Released);
    }

    #[test]
    fn between_short_and_wifi_reset_nothing() {
        assert!(press(0, 5_000, 6_000).is_empty());
        assert!(press(0, 9_960, 11_000).is_empty());
    }

    #[test]
    fn long_hold_resets_wifi_on_release() {
        assert_eq!(press(0, 12_000, 13_000), [(12_040, Action::WifiReset)]);
    }

    #[test]
    fn holding_on_cancels() {
        assert!(press(0, 25_000, 26_000).is_empty());
    }

    #[test]
    fn hold_state_for_the_leds() {
        let mut b = Button::new();
        b.sample(0, true);
        b.sample(40, true);
        assert_eq!(b.hold(1_000), Hold::Pressed);
        assert_eq!(b.hold(10_000), Hold::WifiReset);
        assert_eq!(b.hold(20_000), Hold::Cancelled);
        b.sample(20_000, false);
        b.sample(20_040, false);
        assert_eq!(b.hold(20_100), Hold::Released);
    }
}
