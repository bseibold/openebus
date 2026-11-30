//! Keep-alive of a publishing client (MQTT 3.1.1 §3.1.2.10): when to send
//! PINGREQ, and when the broker counts as gone.
//!
//! A client that publishes with QoS 0 hears nothing from the broker while
//! it publishes; only a PINGREQ is answered (PINGRESP). So the ping must
//! depend on what was *heard*, not on what was sent: a client that sent a
//! value every few seconds but only pinged after half the keep-alive without
//! sending never pinged, heard nothing, and took the broker for gone after
//! 1.5 keep-alive periods (a reconnect every 90 s).
//!
//! Times are milliseconds of any monotonic clock.

/// What the client should do now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Nothing,
    /// Send a PINGREQ.
    Ping,
    /// Nothing heard for 1.5 keep-alive periods despite pings: the broker or
    /// the connection is gone.
    Timeout,
}

/// The keep-alive state of one connection.
#[derive(Debug, Clone, Copy)]
pub struct KeepAlive {
    period_ms: u64,
    last_sent: u64,
    last_heard: u64,
    last_ping: Option<u64>,
}

impl KeepAlive {
    /// A connection made at `now` with the keep-alive `period_s` announced
    /// in CONNECT (and CONNACK heard).
    pub fn new(period_s: u16, now: u64) -> Self {
        Self {
            period_ms: u64::from(period_s) * 1000,
            last_sent: now,
            last_heard: now,
            last_ping: None,
        }
    }

    /// Something was sent.
    pub fn sent(&mut self, now: u64) {
        self.last_sent = now;
    }

    /// Something was received from the broker.
    pub fn heard(&mut self, now: u64) {
        self.last_heard = now;
    }

    /// What to do at `now` (call at least every few seconds).
    pub fn poll(&self, now: u64) -> Action {
        let half = self.period_ms / 2;
        let silent = now.saturating_sub(self.last_heard);
        if silent >= self.period_ms + half {
            return Action::Timeout;
        }
        // the broker must see something within the period (we send at
        // least every half), and we want to hear from it: ping when
        // nothing was heard for half the period, at most once per half
        let ping_due = self.last_ping.is_none_or(|p| now.saturating_sub(p) >= half);
        if (silent >= half || now.saturating_sub(self.last_sent) >= half) && ping_due {
            return Action::Ping;
        }
        Action::Nothing
    }

    /// A PINGREQ was sent at `now`.
    pub fn pinged(&mut self, now: u64) {
        self.last_ping = Some(now);
        self.last_sent = now;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1000;

    /// Runs `secs` seconds: a value sent every `send_every` seconds (0:
    /// never), the broker answers pings after 50 ms unless `deaf`; counts
    /// pings and returns at a timeout.
    fn run(secs: u64, send_every: u64, deaf: bool) -> (u32, Option<u64>) {
        let mut k = KeepAlive::new(60, 0);
        let mut pings = 0;
        let mut answer_at = None;
        for t in (0..=secs * S).step_by(50) {
            if answer_at == Some(t) {
                k.heard(t);
                answer_at = None;
            }
            if send_every > 0 && t % (send_every * S) == 0 && t > 0 {
                k.sent(t);
            }
            if t % S == 0 {
                match k.poll(t) {
                    Action::Nothing => {}
                    Action::Ping => {
                        k.pinged(t);
                        pings += 1;
                        if !deaf {
                            answer_at = Some(t + 50);
                        }
                    }
                    Action::Timeout => return (pings, Some(t / S)),
                }
            }
        }
        (pings, None)
    }

    #[test]
    fn busy_publisher_pings_and_stays_connected() {
        // a value every 2 s for 10 minutes: pings about every 30 s (polled
        // once a second), no timeout
        let (pings, timeout) = run(600, 2, false);
        assert_eq!(timeout, None);
        assert!((18..=20).contains(&pings), "{pings} pings");
    }

    #[test]
    fn idle_client_pings() {
        let (pings, timeout) = run(600, 0, false);
        assert_eq!(timeout, None);
        assert!((18..=20).contains(&pings), "{pings} pings");
    }

    #[test]
    fn silent_broker_times_out_after_one_and_a_half_periods() {
        let (pings, timeout) = run(600, 2, true);
        assert_eq!(timeout, Some(90));
        assert_eq!(pings, 2); // at 30 and 60 s, unanswered
    }
}
