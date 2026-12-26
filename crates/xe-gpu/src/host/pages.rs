//! What the host GPU's copy of guest memory is worth, per 4 KB page.
//!
//! [`Pages`] is for the side that has guest memory, [`Copies`] for the thread
//! that has the card.

use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, AtomicU16, Ordering::*};

const SHIFT: u32 = 12;
pub const PAGE: usize = 1 << SHIFT;
/// The host GPU's copy is as new as memory, or newer.
const CURRENT: u8 = 1;
/// The host GPU wrote the page and memory does not have it yet.
const PENDING: u8 = 2;
/// Counts of samples are on their way there. The host GPU's copy is not
/// CURRENT and never gets them.
const REPORT: u8 = 4;

pub struct Pages {
    /// Shared with CPU threads, which use memory directly where they see 0,
    /// or read it where they see neither PENDING nor REPORT.
    state: Arc<[AtomicU8]>,
    /// Counts changes to memory.
    pub clock: u32,
    /// Pages that memory does not have yet.
    pub pending: u32,
    claims: Claims,
    slots: Arc<Slots>,
}

/// Pages that got a state, so that CPU threads must not keep pointers to
/// them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Claims {
    /// Pages that are no longer to be written.
    pub pages: Vec<u32>,
    /// There are also some, not told which, that are not even to be read.
    pub reads: bool,
}

/// For each page, where CPU threads keep pointers they write through. The
/// number of a slot, which all threads have, is that of the page in their
/// address space, so there is mostly one.
pub struct Slots(Box<[AtomicU16]>);

pub enum Held {
    No,
    In(usize),
    Anywhere,
}

impl Slots {
    const ANYWHERE: u16 = u16::MAX;

    #[inline]
    pub fn hold(&self, page: usize, slot: usize) {
        let new = slot as u16 + 1;
        if self.0[page].compare_exchange(0, new, Relaxed, Relaxed).is_err_and(|old| old != new) {
            self.0[page].store(Slots::ANYWHERE, Relaxed);
        }
    }

    /// Where the pointers to a page are, which are about to go.
    pub fn release(&self, page: usize) -> Held {
        match self.0[page].swap(0, Relaxed) {
            0 => Held::No,
            Slots::ANYWHERE => Held::Anywhere,
            n => Held::In(n as usize - 1),
        }
    }
}

fn pages(at: usize, len: usize) -> Range<usize> {
    at >> SHIFT..(at + len + PAGE - 1) >> SHIFT
}

impl Pages {
    pub fn new(memory: usize) -> Pages {
        Pages {
            state: (0..memory >> SHIFT).map(|_| AtomicU8::new(0)).collect(),
            clock: 1,
            pending: 0,
            claims: Claims::default(),
            slots: Arc::new(Slots((0..memory >> SHIFT).map(|_| AtomicU16::new(0)).collect())),
        }
    }

    pub fn slots(&self) -> &Arc<Slots> {
        &self.slots
    }

    pub fn claims(&self) -> &Claims {
        &self.claims
    }

    /// The claims since the last call, without pages that were written in the
    /// meantime: pointers to those stay, and so must what [`Slots`] knows of
    /// them.
    pub fn claimed(&mut self) -> Claims {
        let mut claims = std::mem::take(&mut self.claims);
        claims.pages.retain(|&n| self.state[n as usize].load(Relaxed) != 0);
        claims
    }

    pub fn shared(&self) -> Arc<[AtomicU8]> {
        self.state.clone()
    }

    /// Whether memory can be used directly, given the state of its page.
    #[inline]
    pub fn open(state: u8, write: bool) -> bool {
        state == 0 || !write && state & (PENDING | REPORT) == 0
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

    /// Whether counts are on their way to somewhere in this range.
    #[inline]
    pub fn reported(&self, at: usize, len: usize) -> bool {
        self.state[self.clip(at, len)].iter().any(|s| s.load(Relaxed) & REPORT != 0)
    }

    /// Counts are on their way to this range. Nothing in it may be pending.
    pub fn report(&mut self, at: usize, len: usize) {
        for s in &self.state[self.clip(at, len)] {
            self.claims.reads |= s.load(Relaxed) & REPORT == 0;
            s.store(REPORT, Relaxed);
        }
        self.clock += 1;
    }

    /// Memory has changed. Nothing in the range may be pending.
    pub fn written(&mut self, at: usize, len: usize) {
        let r = self.clip(at, len);
        self.state[r].iter().for_each(|s| s.store(0, Release));
        self.clock += 1;
    }

    /// The copy of the page at `at` turned out not to be as new as memory.
    pub fn outdated(&mut self, at: usize) {
        let _ = self.state[at >> SHIFT].compare_exchange(CURRENT, 0, Release, Relaxed);
        self.clock += 1;
    }

    /// The ranges in here whose copy is out of date, as bytes. They count
    /// as copied afterwards, except where counts are on their way.
    pub fn stale(&mut self, at: usize, len: usize, mut copy: impl FnMut(Range<usize>)) {
        let r = self.clip(at, len);
        if self.state[r.clone()].iter().all(|s| s.load(Relaxed) & CURRENT != 0) {
            return;
        }
        let mut n = r.start;
        while n < r.end {
            let from = n;
            while n < r.end && self.state[n].load(Relaxed) & CURRENT == 0 {
                if self.state[n].load(Relaxed) == 0 {
                    self.state[n].store(CURRENT, Relaxed);
                    self.claims.pages.push(n as u32);
                }
                n += 1;
            }
            if n > from {
                copy(from << SHIFT..n << SHIFT);
            }
            n += 1;
        }
    }

    /// The host GPU is writing this range, whose copy is current.
    pub fn resolved(&mut self, at: usize, len: usize) {
        for n in self.clip(at, len) {
            let new = self.state[n].load(Relaxed) & PENDING == 0;
            self.pending += new as u32;
            // Nobody got a pointer to a page while it was pending.
            self.claims.reads |= new;
            self.state[n].store(CURRENT | PENDING, Relaxed);
        }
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
            self.pending -= (r.len() >> SHIFT) as u32;
        }
    }

    /// Forget everything about the copy.
    pub fn reset(&mut self) {
        self.state.iter().for_each(|s| s.store(0, Release));
        self.pending = 0;
        self.clock += 1;
    }
}

/// When the copy of each page was changed and used.
pub struct Copies {
    changed: Vec<u32>,
    /// The batch of commands that last used it.
    used: Vec<u64>,
    /// Counts changes.
    pub clock: u32,
}

impl Copies {
    pub fn new(memory: usize) -> Copies {
        Copies { changed: vec![0; memory >> SHIFT], used: vec![0; memory >> SHIFT], clock: 1 }
    }

    fn clip(&self, at: usize, len: usize) -> Range<usize> {
        let r = pages(at, len);
        r.start.min(self.used.len())..r.end.min(self.used.len())
    }

    pub fn change(&mut self, at: usize, len: usize) {
        self.clock += 1;
        let r = self.clip(at, len);
        self.changed[r].fill(self.clock);
    }

    /// When anything in this range last changed.
    pub fn changed(&self, at: usize, len: usize) -> u32 {
        self.changed[self.clip(at, len)].iter().copied().max().unwrap_or(0)
    }

    pub fn using(&mut self, at: usize, len: usize, batch: u64) {
        let r = self.clip(at, len);
        self.used[r].fill(batch);
    }

    /// Whether `batch` uses anything in this range.
    pub fn uses(&self, at: usize, len: usize, batch: u64) -> bool {
        self.used[self.clip(at, len)].contains(&batch)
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

    #[test]
    fn only_pages_that_could_be_read_are_taken_away() {
        let mut p = Pages::new(16 * PAGE);
        p.resolved(2 * PAGE, PAGE);
        assert!(p.claimed().reads);
        p.resolved(2 * PAGE, PAGE);
        assert!(!p.claimed().reads);
        p.resolved(2 * PAGE, 2 * PAGE);
        assert!(p.claimed().reads);
        p.settled(&[2 * PAGE..3 * PAGE, 3 * PAGE..4 * PAGE]);
        p.resolved(3 * PAGE, PAGE);
        assert!(p.claimed().reads);

        p.report(5 * PAGE, 32);
        assert!(p.claimed().reads);
        p.report(5 * PAGE + 32, 32);
        assert!(!p.claimed().reads);
        p.written(5 * PAGE, PAGE);
        p.report(5 * PAGE, 32);
        assert!(p.claimed().reads);
    }

    #[test]
    fn a_pointer_that_stays_is_found_the_next_time() {
        let mut p = Pages::new(16 * PAGE);
        p.slots().hold(2, 7);
        p.stale(2 * PAGE, PAGE, |_| ());
        // Written through the pointer while it was copied.
        p.outdated(2 * PAGE);
        let held = |p: &mut Pages| p.claimed().pages.iter().map(|&n| p.slots().release(n as usize)).collect::<Vec<_>>();
        assert!(held(&mut p).is_empty());
        p.stale(2 * PAGE, PAGE, |_| ());
        assert!(matches!(held(&mut p)[..], [Held::In(7)]));
    }

    #[test]
    fn settling_one_range_leaves_the_others_pending() {
        let mut p = Pages::new(16 * PAGE);
        p.resolved(2 * PAGE, 2 * PAGE);
        p.resolved(8 * PAGE, PAGE);
        p.settled(&[2 * PAGE..4 * PAGE]);
        assert!(!p.pending(2 * PAGE, 2 * PAGE) && p.pending(8 * PAGE, 1));
        assert_eq!((p.pending, p.all_pending()), (1, vec![8 * PAGE..9 * PAGE]));
    }
}
