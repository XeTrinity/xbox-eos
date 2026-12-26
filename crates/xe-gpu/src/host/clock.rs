//! How long the card works on what it is sent.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use wgpu::*;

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
        read.map_async(MapMode::Read, .., move |r| {
            let Some(times) = r.ok().and_then(|()| times.get_mapped_range(..).ok()) else { return };
            let [from, to] = [0, 8].map(|at| u64::from_le_bytes(times[at..at + 8].try_into().unwrap()));
            // The card may start on one before it is done with the last.
            let from = from.max(last.fetch_max(to, Relaxed));
            timings.card_nanos.fetch_add((to.saturating_sub(from) as f64 * nanos) as u64, Relaxed);
        });
    }
}
