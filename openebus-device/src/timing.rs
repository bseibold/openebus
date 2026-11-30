//! Arbitration timing (§6.3, §10.8), decided in the receive interrupt.

/// Earliest start of the address after the `SYN` start edge (§10.8: tZmin).
pub const T_ZMIN_US: u64 = 4300;
/// Allowed delay after tZmin (§6.3: tVmax at ±0 % clock tolerance).
pub const T_VMAX_US: u64 = 60;

/// What the interrupt does at a `SYN` while arbitration is armed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArbitrationPlan {
    /// Busy-wait until this time, then write the address.
    SendAt(u64),
    /// Too late (or start edge unknown): stay armed for the next `SYN`.
    Missed,
}

/// `syn_start`: start edge of the received `SYN`; `advance_us`: how much
/// earlier to write, compensating transceiver and UART delays.
pub fn plan(syn_start: Option<u64>, now: u64, advance_us: u64) -> ArbitrationPlan {
    let Some(syn_start) = syn_start else {
        return ArbitrationPlan::Missed;
    };
    let target = (syn_start + T_ZMIN_US).saturating_sub(advance_us);
    if now > target + T_VMAX_US {
        ArbitrationPlan::Missed
    } else {
        ArbitrationPlan::SendAt(target)
    }
}

/// Bins of a delay histogram.
pub const HISTOGRAM_BINS: usize = 40;
/// Echo and write times: 4290 … 4370 µs in 2 µs, the window tZmin … tZmin +
/// tVmax with 10 µs margin.
pub const WINDOW_HISTOGRAM: (u32, u32) = ((T_ZMIN_US - 10) as u32, 2);
/// When the receive interrupt handles the `SYN` (the UART has the byte once
/// it sampled the middle of the stop bit, about 3960 µs after the start
/// edge): 3900 … 4300 µs in 10 µs. Up to tZmin it waits; later, the address
/// goes out late or not at all.
pub const ENTRY_HISTOGRAM: (u32, u32) = (3900, 10);
/// When other masters start their telegram after a `SYN`: 4250 … 4410 µs in
/// 4 µs, the window with margin, to see where real devices start.
pub const OTHERS_HISTOGRAM: (u32, u32) = (4250, 4);

/// How measured delays (µs after the `SYN` start edge) are distributed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelayHistogram {
    /// First bin.
    pub start_us: u32,
    /// Width of a bin.
    pub width_us: u32,
    /// `counts[i]`: delays in `start + i·width … start + (i+1)·width`.
    pub counts: [u32; HISTOGRAM_BINS],
    /// Delays before the first bin.
    pub below: u32,
    /// Delays after the last bin.
    pub above: u32,
}

impl DelayHistogram {
    pub const fn new((start_us, width_us): (u32, u32)) -> Self {
        Self {
            start_us,
            width_us,
            counts: [0; HISTOGRAM_BINS],
            below: 0,
            above: 0,
        }
    }

    /// Adds the delay from `syn_start` to `at`.
    pub fn record(&mut self, syn_start: u64, at: u64) {
        self.add(at.saturating_sub(syn_start).min(u32::MAX as u64) as u32);
    }

    fn add(&mut self, delay_us: u32) {
        if delay_us < self.start_us {
            self.below = self.below.saturating_add(1);
            return;
        }
        let bin = ((delay_us - self.start_us) / self.width_us) as usize;
        match self.counts.get_mut(bin) {
            Some(c) => *c = c.saturating_add(1),
            None => self.above = self.above.saturating_add(1),
        }
    }
}

/// Arbitration statistics for the status page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArbitrationStats {
    /// Addresses sent.
    pub attempts: u32,
    /// `SYN`s at which the address could not be sent in time.
    pub missed: u32,
    /// Range of the measured delay: start edge of the own address echo after
    /// the `SYN` start edge.
    delay_min_us: u32,
    delay_max_us: u32,
    /// When the own address's echo started (from its start edge; includes
    /// the latency of that edge's interrupt).
    pub histogram: DelayHistogram,
    /// When the address was written (taken right after the write).
    pub written: DelayHistogram,
    /// When the receive interrupt handled the `SYN`.
    pub entry: DelayHistogram,
    /// When other masters started their telegram after a `SYN` (start edge
    /// of its first byte).
    pub others: DelayHistogram,
}

impl Default for ArbitrationStats {
    fn default() -> Self {
        Self::new()
    }
}

impl ArbitrationStats {
    pub const fn new() -> Self {
        Self {
            attempts: 0,
            missed: 0,
            delay_min_us: u32::MAX,
            delay_max_us: 0,
            histogram: DelayHistogram::new(WINDOW_HISTOGRAM),
            written: DelayHistogram::new(WINDOW_HISTOGRAM),
            entry: DelayHistogram::new(ENTRY_HISTOGRAM),
            others: DelayHistogram::new(OTHERS_HISTOGRAM),
        }
    }

    pub fn record_delay(&mut self, syn_start: u64, echo_start: u64) {
        let delay = echo_start.saturating_sub(syn_start).min(u32::MAX as u64) as u32;
        self.delay_min_us = self.delay_min_us.min(delay);
        self.delay_max_us = self.delay_max_us.max(delay);
        self.histogram.add(delay);
    }

    /// `(min, max)` of the measured delays, if any.
    pub fn delay_range_us(&self) -> Option<(u32, u32)> {
        (self.delay_min_us <= self.delay_max_us).then_some((self.delay_min_us, self.delay_max_us))
    }

    /// Whether all measured delays lie within tZmin … tZmin + tVmax.
    pub fn within_window(&self) -> Option<bool> {
        self.delay_range_us()
            .map(|(min, max)| min as u64 >= T_ZMIN_US && max as u64 <= T_ZMIN_US + T_VMAX_US)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plans() {
        // SYN byte received ~4.0 ms after its start edge: wait until 4300 µs
        assert_eq!(plan(Some(1000), 5000, 0), ArbitrationPlan::SendAt(5300));
        assert_eq!(plan(Some(1000), 5000, 40), ArbitrationPlan::SendAt(5260));
        // slightly late but inside tVmax: send right away
        assert_eq!(plan(Some(1000), 5350, 0), ArbitrationPlan::SendAt(5300));
        // beyond the window
        assert_eq!(plan(Some(1000), 5361, 0), ArbitrationPlan::Missed);
        // no start edge seen
        assert_eq!(plan(None, 5000, 0), ArbitrationPlan::Missed);
        // advance larger than the time since start does not underflow
        assert_eq!(plan(Some(0), 0, 10_000), ArbitrationPlan::SendAt(0));
    }

    #[test]
    fn stats() {
        let mut stats = ArbitrationStats::new();
        assert_eq!(stats.delay_range_us(), None);
        assert_eq!(stats.within_window(), None);
        stats.record_delay(1000, 5310);
        stats.record_delay(2000, 6340);
        assert_eq!(stats.delay_range_us(), Some((4310, 4340)));
        assert_eq!(stats.within_window(), Some(true));
        stats.record_delay(3000, 7400);
        assert_eq!(stats.within_window(), Some(false));
        // echo before the SYN start (clock oddity) does not underflow
        stats.record_delay(5000, 4000);
        assert_eq!(stats.delay_range_us(), Some((0, 4400)));
    }

    #[test]
    fn histogram() {
        let mut stats = ArbitrationStats::new();
        for (syn, echo) in [
            (0, 4289),
            (0, 4290),
            (0, 4291),
            (0, 4292),
            (0, 4369),
            (0, 4370),
            (5000, 4000),
        ] {
            stats.record_delay(syn, echo);
        }
        let h = stats.histogram;
        assert_eq!((h.start_us, h.width_us), WINDOW_HISTOGRAM);
        assert_eq!(h.below, 2); // 4289 and the underflow (0)
        assert_eq!(h.counts[0], 2); // 4290, 4291
        assert_eq!(h.counts[1], 1); // 4292
        assert_eq!(h.counts[HISTOGRAM_BINS - 1], 1); // 4369
        assert_eq!(h.above, 1); // 4370
        assert_eq!(h.counts.iter().sum::<u32>() + h.below + h.above, 7);
        // the others have their own range
        let mut entry = DelayHistogram::new(ENTRY_HISTOGRAM);
        entry.record(1000, 1000 + 3965);
        entry.record(1000, 1000 + 4300);
        assert_eq!(entry.counts[6], 1); // 3960..3970
        assert_eq!(entry.above, 1);
        let mut others = DelayHistogram::new(OTHERS_HISTOGRAM);
        others.record(0, 4251);
        others.record(0, 4200);
        assert_eq!((others.counts[0], others.below), (1, 1));
    }
}
