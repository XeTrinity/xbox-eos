//! The console's time next to real time.

use std::time::{Duration, Instant};

/// The host's clock when the console's time was `ticks`.
pub struct Pace {
    at: Instant,
    ticks: u64,
}

impl Pace {
    /// How far behind the console may be and still catch up. The rest is
    /// lost, or it would play too fast after every hold-up.
    const BEHIND: Duration = Duration::from_millis(50);

    pub fn new(ticks: u64) -> Pace {
        Pace { at: Instant::now(), ticks }
    }

    /// When it is, or was, time for `ticks`.
    pub fn due(&mut self, now: Instant, ticks: u64) -> Instant {
        let due = self.at + Duration::from_nanos(ticks.saturating_sub(self.ticks) * 20);
        if now.saturating_duration_since(due) > Pace::BEHIND {
            *self = Pace { at: now - Pace::BEHIND, ticks };
            return self.at;
        }
        due
    }

    /// How far the console, whose time is `ticks`, is ahead of real time.
    pub fn ahead(&mut self, now: Instant, ticks: u64) -> Duration {
        self.due(now, ticks).saturating_duration_since(now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_hold_up_is_made_up_and_a_long_one_forgotten() {
        let mut p = Pace::new(0);
        let (t, ms) = (p.at, Duration::from_millis);
        assert_eq!(p.ahead(t, 500_000), ms(10));
        assert_eq!(p.ahead(t + ms(30), 500_000), Duration::ZERO);
        assert_eq!(p.ahead(t + ms(30), 2_000_000), ms(10), "still by the first clock");
        assert_eq!(p.ahead(t + ms(1000), 2_000_000), Duration::ZERO);
        assert_eq!(p.ahead(t + ms(1000), 5_000_000), ms(10), "50 ms made up of 960");
    }
}
