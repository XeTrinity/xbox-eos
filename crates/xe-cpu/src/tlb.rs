//! A thread's software-loaded TLB.

use std::io::{Read, Result, Write};
use std::ops::Deref;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering::*};

use xe_state::State;

use crate::TlbEntry;

/// log2 of the sizes the hardware has.
const SIZES: [u32; 3] = [12, 16, 24];
const BUCKETS: usize = 1024;
/// Where entries of any other shape count, which only harnesses make.
const OTHER: usize = SIZES.len() * BUCKETS;

/// The entries in the order they were loaded.
#[derive(Default)]
pub struct Tlb {
    entries: Vec<TlbEntry>,
    counts: Arc<Counts>,
}

/// How many entries a TLB has, by size and address. Most of the kernel's
/// flushes are for pages that are not there, and this tells without a walk
/// over the entries, to other host threads as well.
pub struct Counts([AtomicU16; OTHER + 1]);

impl Default for Counts {
    fn default() -> Self {
        Counts([const { AtomicU16::new(0) }; OTHER + 1])
    }
}

impl Counts {
    /// Whether a tlbiel with this RB certainly finds nothing to drop now.
    /// Then what the thread did through earlier entries can be seen too.
    pub fn nothing_for(&self, rb: u64) -> bool {
        let none = |i: usize| self.0[i].load(Acquire) == 0;
        rb & 0xC00 != 0xC00 && none(OTHER) && (0..SIZES.len()).all(|k| none(bucket(k, rb)))
    }

    /// Only the thread itself changes them.
    fn set(&self, e: &TlbEntry, change: impl Fn(u16) -> u16) {
        let size = SIZES.iter().position(|s| e.size == 1 << s && e.ea & (e.size - 1) == 0);
        let n = &self.0[size.map_or(OTHER, |k| bucket(k, e.ea))];
        n.store(change(n.load(Relaxed)), Release);
    }
}

fn bucket(size: usize, ea: u64) -> usize {
    size * BUCKETS + (ea >> SIZES[size]) as usize % BUCKETS
}

impl Tlb {
    pub fn counts(&self) -> &Arc<Counts> {
        &self.counts
    }

    pub fn push(&mut self, e: TlbEntry) {
        self.counts.set(&e, |n| n + 1);
        self.entries.push(e);
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&TlbEntry) -> bool) {
        self.entries.retain(|e| {
            let stays = keep(e);
            if !stays {
                self.counts.set(e, |n| n - 1);
            }
            stays
        });
    }

    pub fn clear(&mut self) {
        self.retain(|_| false);
    }
}

impl Clone for Tlb {
    fn clone(&self) -> Self {
        let mut new = Tlb::default();
        self.entries.iter().for_each(|&e| new.push(e));
        new
    }
}

impl Deref for Tlb {
    type Target = [TlbEntry];

    fn deref(&self) -> &[TlbEntry] {
        &self.entries
    }
}

impl State for Tlb {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        self.entries.save(w)
    }

    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        let mut entries = Vec::new();
        entries.load(r)?;
        self.clear();
        entries.into_iter().for_each(|e| self.push(e));
        Ok(())
    }
}
