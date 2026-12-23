//! What the host GPU's copy of guest memory is worth, per 4 KB page.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering::*};

const SHIFT: u32 = 12;
pub const PAGE: usize = 1 << SHIFT;
/// The host GPU's copy is as new as memory, or newer.
const CURRENT: u8 = 1;
/// The host GPU wrote the page and memory does not have it yet.
const PENDING: u8 = 2;

pub struct Pages {
    /// Shared with CPU threads, which use memory directly where they see 0,
    /// or read it where they see no PENDING.
    state: Arc<[AtomicU8]>,
    /// The clock when the copy last changed.
    changed: Vec<u32>,
    /// The batch of commands that last used the copy.
    used: Vec<u64>,
    /// Counts changes to memory or the copy.
    pub clock: u32,
    /// Pages that memory does not have yet.
    pub pending: u32,
    /// Pages got a state since this was last cleared, so the CPU must not
    /// keep pointers to them.
    pub claimed: bool,
}

fn pages(at: usize, len: usize) -> Range<usize> {
    at >> SHIFT..(at + len + PAGE - 1) >> SHIFT
}

impl Pages {
    pub fn new(memory: usize) -> Pages {
        Pages { state: (0..memory >> SHIFT).map(|_| AtomicU8::new(0)).collect(), changed: vec![0; memory >> SHIFT], used: vec![0; memory >> SHIFT], clock: 1, pending: 0, claimed: false }
    }

    pub fn shared(&self) -> Arc<[AtomicU8]> {
        self.state.clone()
    }

    /// Whether memory can be used directly, given the state of its page.
    #[inline]
    pub fn open(state: u8, write: bool) -> bool {
        state == 0 || !write && state & PENDING == 0
    }

    fn clip(&self, at: usize, len: usize) -> Range<usize> {
        let r = pages(at, len);
        r.start.min(self.state.len())..r.end.min(self.state.len())
    }

    /// Whether writing to this range concerns the host GPU.
    #[inline]
    pub fn watched(&self, at: usize, len: usize) -> bool {
        self.state[self.clip(at, len)].iter().any(|s| s.load(Relaxed) != 0)
    }

    /// Whether memory lacks something in this range.
    #[inline]
    pub fn pending(&self, at: usize, len: usize) -> bool {
        self.pending != 0 && self.state[self.clip(at, len)].iter().any(|s| s.load(Relaxed) & PENDING != 0)
    }

    /// Memory has changed. Nothing in the range may be pending.
    pub fn written(&mut self, at: usize, len: usize) {
        let r = self.clip(at, len);
        self.state[r].iter().for_each(|s| s.store(0, Release));
        self.clock += 1;
    }

    /// The ranges in here whose copy is out of date, as bytes. They count
    /// as copied afterwards.
    pub fn stale(&mut self, at: usize, len: usize, mut copy: impl FnMut(Range<usize>)) {
        let r = self.clip(at, len);
        if self.state[r.clone()].iter().all(|s| s.load(Relaxed) != 0) {
            return;
        }
        self.clock += 1;
        self.claimed = true;
        let mut n = r.start;
        while n < r.end {
            let from = n;
            while n < r.end && self.state[n].load(Relaxed) == 0 {
                self.state[n].store(CURRENT, Relaxed);
                self.changed[n] = self.clock;
                n += 1;
            }
            if n > from {
                copy(from << SHIFT..n << SHIFT);
            }
            n += 1;
        }
    }

    /// Whether [`Pages::stale`] would copy over what commands in `batch` use.
    pub fn replaces(&self, at: usize, len: usize, batch: u64) -> bool {
        self.clip(at, len).any(|n| self.state[n].load(Relaxed) == 0 && self.used[n] == batch)
    }

    /// Commands in `batch` use this range.
    pub fn using(&mut self, at: usize, len: usize, batch: u64) {
        let r = self.clip(at, len);
        self.used[r].fill(batch);
    }

    /// Whether [`Pages::stale`] would find anything.
    pub fn any_stale(&self, at: usize, len: usize) -> bool {
        self.state[self.clip(at, len)].iter().any(|s| s.load(Relaxed) == 0)
    }

    /// The host GPU is writing this range, whose copy is current.
    pub fn resolved(&mut self, at: usize, len: usize) {
        self.clock += 1;
        self.claimed = true;
        for n in self.clip(at, len) {
            self.pending += (self.state[n].load(Relaxed) & PENDING == 0) as u32;
            self.state[n].store(CURRENT | PENDING, Relaxed);
            self.changed[n] = self.clock;
        }
    }

    /// When the copy of anything in this range last changed.
    pub fn changed(&self, at: usize, len: usize) -> u32 {
        self.changed[self.clip(at, len)].iter().copied().max().unwrap_or(0)
    }

    /// The pending ranges, as bytes. Call [`Pages::settled`] once memory has
    /// them.
    pub fn all_pending(&self) -> Vec<Range<usize>> {
        let mut out: Vec<Range<usize>> = Vec::new();
        if self.pending == 0 {
            return out;
        }
        for (n, s) in self.state.iter().enumerate() {
            if s.load(Relaxed) & PENDING != 0 {
                match out.last_mut() {
                    Some(r) if r.end == n << SHIFT => r.end += PAGE,
                    _ => out.push(n << SHIFT..(n + 1) << SHIFT),
                }
            }
        }
        out
    }

    pub fn settled(&mut self, ranges: &[Range<usize>]) {
        for r in ranges {
            self.state[r.start >> SHIFT..r.end >> SHIFT].iter().for_each(|s| s.store(CURRENT, Release));
        }
        self.pending = 0;
    }

    /// Forget everything about the copy.
    pub fn reset(&mut self) {
        self.state.iter().for_each(|s| s.store(0, Release));
        self.pending = 0;
        self.clock += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_copied_once_until_it_is_written() {
        let mut p = Pages::new(16 * PAGE);
        let mut got = Vec::new();
        p.stale(PAGE + 5, 2 * PAGE, |r| got.push(r));
        assert_eq!(got, [PAGE..4 * PAGE]);
        p.stale(PAGE, 3 * PAGE, |_| panic!("nothing changed"));
        assert!(p.watched(2 * PAGE, 4) && !p.watched(5 * PAGE, 4));
        p.written(2 * PAGE + 8, 4);
        got.clear();
        p.stale(PAGE, 3 * PAGE, |r| got.push(r));
        assert_eq!(got, [2 * PAGE..3 * PAGE]);
    }

    #[test]
    fn only_what_the_batch_uses_is_in_the_way_of_a_copy() {
        let mut p = Pages::new(16 * PAGE);
        p.stale(0, 4 * PAGE, |_| ());
        p.using(0, PAGE, 1);
        p.using(PAGE, PAGE, 2);
        assert!(!p.replaces(0, 4 * PAGE, 2));
        p.written(0, 4 * PAGE);
        assert!(p.replaces(0, 4 * PAGE, 2));
        assert!(!p.replaces(0, PAGE, 2) && !p.replaces(2 * PAGE, PAGE, 2));
    }

    #[test]
    fn resolved_pages_are_pending_once() {
        let mut p = Pages::new(16 * PAGE);
        p.resolved(2 * PAGE, PAGE);
        p.resolved(3 * PAGE, 2 * PAGE);
        p.resolved(2 * PAGE, PAGE);
        assert_eq!(p.pending, 3);
        assert!(p.pending(4 * PAGE + 9, 1) && !p.pending(PAGE, PAGE));
        let all = p.all_pending();
        assert_eq!(all, [2 * PAGE..5 * PAGE]);
        p.settled(&all);
        assert!(!p.pending(2 * PAGE, PAGE) && p.watched(2 * PAGE, 1));
        assert!(p.all_pending().is_empty());
    }
}
