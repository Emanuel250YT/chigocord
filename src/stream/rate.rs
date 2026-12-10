//! The stream's bitrate follows what the network carries, as WebRTC's loss-based control does:
//! when the server's receiver reports show packets lost, or frames pile up before they can be
//! sent, the encoder is told to send fewer bits (the picture stays at its size and frame rate,
//! a little softer), so frames keep arriving whole. Once the reports stay clean, the bitrate
//! climbs back to the quality's own.

use std::time::{Duration, Instant};

/// Above this loss the bitrate goes down.
const LOSSY: f32 = 0.04;
/// At or below this loss the network counts as clean.
const CLEAN: f32 = 0.01;
/// The bitrate never goes under this share of the quality's.
const FLOOR: f32 = 0.3;
/// Steps down are at least this far apart, so one burst of loss is not counted twice.
const STEP_DOWN: Duration = Duration::from_secs(1);
/// How long the network must stay clean before the bitrate climbs, and between steps up.
const CALM: Duration = Duration::from_secs(5);
const STEP_UP: Duration = Duration::from_secs(2);

pub struct RateControl {
    top: u32,
    floor: u32,
    current: u32,
    changed: Option<Instant>,
    clean_since: Option<Instant>,
}

impl RateControl {
    /// Starts at `top`, the quality's bitrate.
    pub fn new(top: u32) -> Self {
        Self { top, floor: (top as f32 * FLOOR) as u32, current: top, changed: None, clean_since: None }
    }

    #[cfg(test)]
    pub fn current(&self) -> u32 {
        self.current
    }

    /// A receiver report's fraction of packets lost (of 256). Returns the new bitrate when it
    /// should change.
    pub fn report(&mut self, fraction_lost: u8, now: Instant) -> Option<u32> {
        let loss = f32::from(fraction_lost) / 256.0;
        if loss > LOSSY {
            self.clean_since = None;
            if self.recently(now, STEP_DOWN) {
                return None;
            }
            // Down in proportion to the loss, and by a tenth at least.
            let factor = (1.0 - 0.5 * loss).min(0.9);
            return self.set((self.current as f32 * factor) as u32, now);
        }
        if loss > CLEAN {
            // A little loss: hold where it is.
            self.clean_since = None;
            return None;
        }
        let since = *self.clean_since.get_or_insert(now);
        if self.current < self.top && now.duration_since(since) >= CALM && !self.recently(now, STEP_UP) {
            return self.set((self.current as f32 * 1.08) as u32 + 1, now);
        }
        None
    }

    /// Frames had to be held back because the network side could not take them.
    pub fn congested(&mut self, now: Instant) -> Option<u32> {
        self.clean_since = None;
        if self.recently(now, STEP_DOWN) {
            return None;
        }
        self.set((self.current as f32 * 0.85) as u32, now)
    }

    fn recently(&self, now: Instant, gap: Duration) -> bool {
        self.changed.is_some_and(|at| now.duration_since(at) < gap)
    }

    fn set(&mut self, bits: u32, now: Instant) -> Option<u32> {
        let bits = bits.clamp(self.floor, self.top);
        if bits == self.current {
            return None;
        }
        self.current = bits;
        self.changed = Some(now);
        Some(bits)
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::stream::rate::RateControl;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn loss_lowers_the_bitrate_down_to_a_floor() {
        let start = Instant::now();
        let mut rate = RateControl::new(2_500_000);
        // 10% lost: down by a tenth at least.
        let first = rate.report(26, start).unwrap();
        assert!(first <= 2_250_000, "{first}");
        // The same burst reported again right away is not counted twice.
        assert_eq!(rate.report(26, start + SECOND / 2), None);
        let mut now = start;
        for _ in 0..40 {
            now += SECOND * 2;
            rate.report(80, now);
        }
        assert_eq!(rate.current(), 750_000, "never under 30% of the quality's bitrate");
    }

    #[test]
    fn a_little_loss_holds_and_a_clean_network_climbs_back() {
        let start = Instant::now();
        let mut rate = RateControl::new(2_500_000);
        let low = rate.congested(start).unwrap();
        assert_eq!(rate.report(4, start + SECOND * 2), None, "about 1.6% lost: hold");
        assert_eq!(rate.current(), low);
        // Clean, but not for long enough yet.
        assert_eq!(rate.report(0, start + SECOND * 3), None);
        assert_eq!(rate.report(0, start + SECOND * 6), None);
        let up = rate.report(0, start + SECOND * 9).unwrap();
        assert!(up > low);
        let mut now = start + SECOND * 9;
        for _ in 0..60 {
            now += SECOND * 2;
            rate.report(0, now);
        }
        assert_eq!(rate.current(), 2_500_000, "back to the quality's bitrate, not above");
    }
}
