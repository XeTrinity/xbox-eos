//! How long the card works on what it is sent.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use wgpu::*;
use xe_probe::Track;

use super::Card;

/// Submissions that may be under way at once and still be told apart.
const PLACES: u32 = 256;
const PAIR: u64 = 16;

pub struct Clock {
    queries: QuerySet,
    /// Resolving queries wants places 256 bytes apart.
    ticks: Buffer,
    next: u32,
    /// When the last submission ended, in ticks.
    last: Arc<AtomicU64>,
    nanos: f64,
    known: Arc<Mutex<Known>>,
}

impl Clock {
    pub const NEEDED: Features = Features::TIMESTAMP_QUERY.union(Features::TIMESTAMP_QUERY_INSIDE_ENCODERS);

    /// None if the card cannot tell the time.
    pub fn new(card: &Card) -> Option<Clock> {
        let d = &card.device;
        d.features().contains(Clock::NEEDED).then(|| Clock {
            queries: d.create_query_set(&QuerySetDescriptor { label: Some("clock"), ty: QueryType::Timestamp, count: 2 * PLACES }),
            ticks: d.create_buffer(&BufferDescriptor {
                label: Some("ticks"),
                size: PLACES as u64 * 256,
                usage: BufferUsages::QUERY_RESOLVE | BufferUsages::COPY_SRC,
                mapped_at_creation: false,
            }),
            next: 0,
            last: Arc::default(),
            nanos: card.queue.get_timestamp_period() as f64,
            known: Arc::default(),
        })
    }

    /// What goes before and after the commands of a submission, and where the
    /// card then puts the two times.
    pub fn around(&mut self, d: &Device) -> (CommandBuffer, CommandBuffer, Buffer) {
        let n = self.next;
        self.next = (n + 1) % PLACES;
        let read = d.create_buffer(&BufferDescriptor {
            label: Some("times"),
            size: PAIR,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let [mut before, mut after] = [(); 2].map(|()| d.create_command_encoder(&Default::default()));
        before.write_timestamp(&self.queries, 2 * n);
        after.write_timestamp(&self.queries, 2 * n + 1);
        after.resolve_query_set(&self.queries, 2 * n..2 * n + 2, &self.ticks, n as u64 * 256);
        after.copy_buffer_to_buffer(&self.ticks, n as u64 * 256, &read, 0, Some(PAIR));
        (before.finish(), after.finish(), read)
    }

    /// Add the time to the card's once it is known. Call after submitting.
    pub fn collect(&self, card: &Card, read: Buffer) {
        let (timings, last, nanos, times) = (card.timings.clone(), self.last.clone(), self.nanos, read.clone());
        let known = self.known.clone();
        read.map_async(MapMode::Read, .., move |r| {
            let Some(times) = r.ok().and_then(|()| times.get_mapped_range(..).ok()) else { return };
            let [from, to] = [0, 8].map(|at| u64::from_le_bytes(times[at..at + 8].try_into().unwrap()));
            // The card may start on one before it is done with the last.
            let from = from.max(last.fetch_max(to, Relaxed));
            let took = to.saturating_sub(from) as f64 * nanos;
            timings.card_nanos.fetch_add(took as u64, Relaxed);
            let ended = known.lock().unwrap().instant(to as f64 * nanos, Instant::now());
            if let Some(began) = ended.checked_sub(Duration::from_nanos(took as u64)) {
                xe_probe::record(Track::Card, "Draws", began, ended);
            }
        });
    }
}

/// What the card's clock says about the host's.
///
/// All that is known is that a submission had ended when its times arrived. The
/// quickest arrival is the closest to the truth. The clocks drift apart, so it
/// counts for less as it gets older.
#[derive(Default)]
struct Known {
    /// A time by both clocks, the card's in nanoseconds.
    both: Option<(Instant, f64)>,
}

impl Known {
    /// More than clocks drift: the share by which old knowledge gets worse.
    const DRIFT: f64 = 1e-4;

    /// When it was `card` by the card's clock, which has just arrived.
    fn instant(&mut self, card: f64, now: Instant) -> Instant {
        let expected = self.both.map(|(host, then)| {
            let passed = (card - then).max(0.0) * (1.0 + Known::DRIFT);
            host + Duration::from_nanos(passed as u64)
        });
        let ended = expected.map_or(now, |e| e.min(now));
        self.both = Some((ended, card));
        ended
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_quickest_answer_tells_how_the_clocks_compare() {
        let (start, mut known) = (Instant::now(), Known::default());
        let ms = |n| start + Duration::from_millis(n);
        assert_eq!(known.instant(0.0, ms(9)), ms(9));
        assert_eq!(known.instant(10e6, ms(12)), ms(12));
        let slow = known.instant(20e6, ms(40));
        assert!(slow >= ms(22) && slow < ms(23));
    }
}
