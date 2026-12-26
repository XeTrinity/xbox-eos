//! A thread's software-loaded TLB.

use std::io::{Read, Result, Write};
use std::iter::successors;
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering::*};

use xe_state::{State, bad};

use crate::TlbEntry;

/// log2 of the sizes the hardware has.
const SIZES: [u32; 3] = [12, 16, 24];
const BUCKETS: usize = 1024;
/// The list of entries of any other shape, which only harnesses make.
const OTHER: usize = SIZES.len() * BUCKETS;
/// Lists by congruence class begin here.
const CLASSES: usize = OTHER + 1;
const LISTS: usize = CLASSES + 256;

/// The entries, each in the list for its size and address, and in the one for
/// its class if it is in a hardware slot.
#[derive(Default)]
pub struct Tlb {
    nodes: Vec<Node>,
    /// Numbers of the nodes that hold no entry.
    free: Vec<u16>,
    loads: u64,
    index: Arc<TlbIndex>,
}

#[derive(Clone, Copy)]
struct Node {
    entry: TlbEntry,
    /// Where entries overlap, the one loaded first counts.
    age: u64,
    /// The next one in the list by address and in the one by class.
    next: [u16; 2],
}

/// The first node of each list, counted from 1, or 0 if the list is empty.
/// Most of the kernel's flushes are for pages that are not there, and this
/// tells other host threads so as well.
pub struct TlbIndex([AtomicU16; LISTS]);

impl Default for TlbIndex {
    fn default() -> Self {
        TlbIndex([const { AtomicU16::new(0) }; LISTS])
    }
}

impl TlbIndex {
    /// Whether a tlbiel with this RB certainly finds nothing to drop now.
    /// Then what the thread did through earlier entries can be seen too.
    pub fn nothing_for(&self, rb: u64) -> bool {
        let none = |list: usize| self.0[list].load(Acquire) == 0;
        match class_named(rb) {
            Some(class) => none(class_list(class)),
            None => page_lists(rb).into_iter().all(none),
        }
    }

    fn first(&self, list: usize) -> u16 {
        self.0[list].load(Relaxed)
    }
}

/// The class a tlbiel with this RB empties (IS = 3), if not just a page.
fn class_named(rb: u64) -> Option<u16> {
    (rb & 0xC00 == 0xC00).then_some((rb >> 12 & 0xFF) as u16)
}

fn class_list(class: u16) -> usize {
    CLASSES + class as usize % (LISTS - CLASSES)
}

fn bucket(size: usize, ea: u64) -> usize {
    size * BUCKETS + (ea >> SIZES[size]) as usize % BUCKETS
}

/// The lists that can have an entry for `ea`.
fn page_lists(ea: u64) -> [usize; 4] {
    [bucket(0, ea), bucket(1, ea), bucket(2, ea), OTHER]
}

/// The lists `e` is in: by address and by class.
fn lists_of(e: &TlbEntry) -> [Option<usize>; 2] {
    let size = SIZES.iter().position(|s| e.size == 1 << s && e.ea & (e.size - 1) == 0);
    [Some(size.map_or(OTHER, |k| bucket(k, e.ea))), e.slot.map(|s| class_list(s >> 4))]
}

fn covers(e: &TlbEntry, ea: u64) -> bool {
    ea >= e.ea && ea - e.ea < e.size
}

impl Tlb {
    pub fn index(&self) -> &Arc<TlbIndex> {
        &self.index
    }

    pub fn len(&self) -> usize {
        self.nodes.len() - self.free.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// All entries in the order they were loaded.
    pub fn entries(&self) -> Vec<TlbEntry> {
        let mut all: Vec<_> = (0..CLASSES).flat_map(|list| self.by_address(list)).collect();
        all.sort_unstable_by_key(|n| n.age);
        all.into_iter().map(|n| n.entry).collect()
    }

    /// The entry that translates `ea`.
    pub fn find(&self, ea: u64) -> Option<&TlbEntry> {
        let all = page_lists(ea).into_iter().flat_map(|list| self.by_address(list));
        all.filter(|n| covers(&n.entry, ea)).min_by_key(|n| n.age).map(|n| &n.entry)
    }

    pub fn push(&mut self, entry: TlbEntry) {
        let at = self.free.pop().unwrap_or_else(|| {
            self.nodes.push(Node { entry, age: 0, next: [0; 2] });
            self.nodes.len().try_into().expect("more TLB entries than any console has")
        });
        let next = lists_of(&entry).map(|list| {
            let list = list?;
            let next = self.index.first(list);
            self.index.0[list].store(at, Release);
            Some(next)
        });
        self.nodes[at as usize - 1] = Node { entry, age: self.loads, next: next.map(Option::unwrap_or_default) };
        self.loads += 1;
    }

    /// Load a page of one of the hardware's sizes into its slot. Returns what
    /// had to go: the entry that was in the slot and those that overlap.
    pub fn replace(&mut self, new: TlbEntry) -> Vec<TlbEntry> {
        let mut out = Vec::new();
        if let Some(slot) = new.slot {
            self.take(class_list(slot >> 4), |e| e.slot == new.slot, &mut out);
        }
        let overlaps = |e: &TlbEntry| covers(e, new.ea) || covers(&new, e.ea);
        for (k, s) in SIZES.iter().enumerate() {
            for page in 0..(new.size >> s).clamp(1, BUCKETS as u64) {
                self.take(bucket(k, new.ea + (page << s)), overlaps, &mut out);
            }
        }
        self.take(OTHER, overlaps, &mut out);
        self.push(new);
        out
    }

    /// Drop and return the entries that the RB of a tlbie or tlbiel names.
    pub fn invalidate(&mut self, rb: u64) -> Vec<TlbEntry> {
        let mut out = Vec::new();
        if let Some(class) = class_named(rb) {
            self.take(class_list(class), |e| e.slot.is_some_and(|s| s >> 4 == class), &mut out);
        } else {
            let ea = rb & !0xFFF;
            page_lists(ea).into_iter().for_each(|list| self.take(list, |e| covers(e, ea), &mut out));
        }
        out
    }

    /// Drop everything. The index stays the one that others look at.
    pub fn clear(&mut self) {
        self.index.0.iter().for_each(|first| first.store(0, Release));
        self.nodes.clear();
        self.free.clear();
    }

    fn node(&self, at: u16) -> Option<&Node> {
        self.nodes.get((at as usize).wrapping_sub(1))
    }

    fn by_address(&self, list: usize) -> impl Iterator<Item = &Node> {
        successors(self.node(self.index.first(list)), |n| self.node(n.next[0]))
    }

    /// Move the entries of a list that are `gone` to `out`.
    fn take(&mut self, list: usize, gone: impl Fn(&TlbEntry) -> bool, out: &mut Vec<TlbEntry>) {
        let mut at = self.index.first(list);
        while let Some(&n) = self.node(at) {
            if gone(&n.entry) {
                self.remove(at, &n);
                out.push(n.entry);
            }
            at = n.next[(list >= CLASSES) as usize];
        }
    }

    /// Take node `at`, which is `n`, out of its lists.
    fn remove(&mut self, at: u16, n: &Node) {
        for (by, list) in lists_of(&n.entry).into_iter().enumerate() {
            let Some(list) = list else { continue };
            let first = self.index.first(list);
            if first == at {
                self.index.0[list].store(n.next[by], Release);
                continue;
            }
            let mut before = first as usize - 1;
            while self.nodes[before].next[by] != at {
                before = self.nodes[before].next[by] as usize - 1;
            }
            self.nodes[before].next[by] = n.next[by];
        }
        self.free.push(at);
    }
}

/// With an index of its own.
impl Clone for Tlb {
    fn clone(&self) -> Self {
        let mut new = Tlb::default();
        self.entries().into_iter().for_each(|e| new.push(e));
        new
    }
}

impl State for Tlb {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        self.entries().save(w)
    }

    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        let mut entries = Vec::new();
        entries.load(r)?;
        if entries.len() > u16::MAX as usize {
            return Err(bad("too many TLB entries"));
        }
        self.clear();
        entries.into_iter().for_each(|e| self.push(e));
        Ok(())
    }
}
