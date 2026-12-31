//! What is where in memory: pages of physical memory, and the ranges of
//! addresses that programs reserve and fill.
//!
//! The ranges and their page sizes are described by the Xenia project
//! (`memory.cc`); the real kernel's mappings match them.

use std::collections::BTreeMap;

pub const PAGE: u32 = 0x1000;
pub const LARGE: u32 = 0x1_0000;
const PAGES: usize = 0x2000_0000 / PAGE as usize;
/// Below this address everything goes through the page table.
const MAPPED_END: u32 = 0xA000_0000;

/// Physical memory below this is the system's, 32 MB, and the rest is the
/// title's. The system can use some of that as well when its own is full.
const SYSTEM_END: u32 = 0x200_0000;

/// Where the kernel's own data is, one to one with physical memory.
pub const KERNEL: u32 = 0x8004_0000;
pub const KERNEL_END: u32 = 0x8020_0000;

pub mod protect {
    pub const NO_ACCESS: u32 = 1;
    pub const READ_ONLY: u32 = 2;
    pub const READ_WRITE: u32 = 4;
    pub const LARGE_PAGES: u32 = 0x2000_0000;
    pub const PAGES_16MB: u32 = 0x8000_0000;
}

/// Ranges of addresses that are given out, with the size of their pages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub start: u32,
    pub end: u32,
    pub page: u32,
}

pub const TITLE_SMALL: Area = Area { start: 0x0001_0000, end: 0x3000_0000, page: PAGE };
/// The kernel's pool and the stacks of threads.
pub const SYSTEM_SMALL: Area = Area { start: 0x3000_0000, end: 0x4000_0000, page: PAGE };
pub const TITLE_LARGE: Area = Area { start: 0x4000_0000, end: 0x7000_0000, page: LARGE };
pub const TITLE_STACKS: Area = Area { start: 0x7000_0000, end: 0x7800_0000, page: LARGE };
pub const SYSTEM_LARGE: Area = Area { start: 0x7800_0000, end: 0x7F00_0000, page: LARGE };
pub const SYSTEM_ENCRYPTED: Area = Area { start: 0x8C00_0000, end: 0x8D00_0000, page: LARGE };
pub const TITLE_ENCRYPTED: Area = Area { start: 0x8D00_0000, end: 0x8E00_0000, page: LARGE };

/// What titles ask for and lose when they end.
pub const TITLES: [Area; 4] = [TITLE_SMALL, TITLE_LARGE, TITLE_STACKS, TITLE_ENCRYPTED];

/// A reserved range.
#[derive(Debug, Clone, Default)]
pub struct Region {
    pub size: u32,
    pub page: u32,
    pub protect: u32,
    /// The protection of each page that has memory, or 0.
    pub pages: Vec<u32>,
    /// Whether the memory behind it is somebody else's.
    pub borrowed: bool,
}

xe_state::state!(Region { size, page, protect, pages, borrowed });

#[derive(Debug, Clone, Copy, Default)]
pub struct Physical {
    pub size: u32,
    pub protect: u32,
    /// The highest bits of the addresses it is used through.
    pub view: u32,
    /// Whether it stays when the title ends.
    pub system: bool,
}

xe_state::state!(Physical { size, protect, view, system });

pub struct Memory {
    /// The physical page of each page of addresses, plus one.
    table: Vec<u32>,
    used: Vec<bool>,
    /// Of the title and of the system.
    pub free_pages: [u32; 2],
    /// The fewest there have been.
    pub fewest_pages: [u32; 2],
    pub regions: BTreeMap<u32, Region>,
    pub physical: BTreeMap<u32, Physical>,
    /// Addresses whose mapping has gone, which the processor may still know.
    pub stale: Vec<(u32, u32)>,
    /// Physical pages that have to be cleared before use.
    pub dirty: Vec<(u32, u32)>,
}

xe_state::state!(Memory { table, used, free_pages, fewest_pages, regions, physical, stale, dirty });

/// Devices that programs reach at fixed addresses: the graphics processor and
/// the southbridge, where the sound decoder is.
const DEVICES: [(u32, u32, u64); 2] = [(0x7FC8_0000, 0x7FC9_0000, 0x200_EC80_0000), (0x7FEA_0000, 0x7FEB_0000, 0x200_EA00_0000)];

impl Default for Memory {
    fn default() -> Self {
        let free_pages = [PAGES as u32 - SYSTEM_END / PAGE, SYSTEM_END / PAGE];
        let mut m = Memory {
            table: vec![0; (MAPPED_END / PAGE) as usize],
            used: vec![false; PAGES],
            free_pages,
            fewest_pages: free_pages,
            regions: BTreeMap::new(),
            physical: BTreeMap::new(),
            stale: Vec::new(),
            dirty: Vec::new(),
        };
        // The vectors, which are never read, and the kernel's data.
        let end = KERNEL_END & 0x1FFF_FFFF;
        m.take(0, end);
        m.map(KERNEL, KERNEL & 0x1FFF_FFFF, KERNEL_END - KERNEL);
        m
    }
}

impl Memory {
    /// The physical address behind `ea`, and how many bytes from there on are
    /// certain to follow it.
    pub fn translate(&self, ea: u32) -> Option<(u64, u32)> {
        let left = PAGE - ea % PAGE;
        if ea < MAPPED_END {
            let page = self.table[(ea / PAGE) as usize];
            if page != 0 {
                return Some((((page - 1) * PAGE + ea % PAGE) as u64, left));
            }
            let device = DEVICES.iter().find(|d| (d.0..d.1).contains(&ea))?;
            return Some((device.2 + (ea - device.0) as u64, left));
        }
        let pa = physical_of(ea);
        (pa < 0x2000_0000).then_some((pa as u64, left))
    }

    /// The largest page of the processor's that `ea` can be in: its start, its
    /// size and its physical address.
    pub fn page_of(&self, ea: u32) -> Option<(u32, u32, u64)> {
        let known = |at| self.translate(at).map(|(pa, _)| pa);
        [0x100_0000, LARGE, PAGE].into_iter().find_map(|size| {
            let start = ea / size * size;
            let pa = known(start)?;
            // Above, one address after the other has memory.
            let step = if start < MAPPED_END { PAGE } else { size - PAGE };
            let whole = (0..size).step_by(step.max(PAGE) as usize).all(|o| known(start + o) == Some(pa + o as u64));
            whole.then_some((start, size, pa))
        })
    }

    fn take(&mut self, pa: u32, size: u32) {
        for p in pa / PAGE..(pa + size).div_ceil(PAGE) {
            debug_assert!(!self.used[p as usize]);
            self.used[p as usize] = true;
            self.free_pages[(p < SYSTEM_END / PAGE) as usize] -= 1;
        }
        self.fewest_pages = std::array::from_fn(|i| self.fewest_pages[i].min(self.free_pages[i]));
    }

    fn give(&mut self, pa: u32, size: u32) {
        for p in pa / PAGE..(pa + size).div_ceil(PAGE) {
            if std::mem::take(&mut self.used[p as usize]) {
                self.free_pages[(p < SYSTEM_END / PAGE) as usize] += 1;
            }
        }
    }

    fn map(&mut self, ea: u32, pa: u32, size: u32) {
        for i in 0..size.div_ceil(PAGE) {
            self.table[(ea / PAGE + i) as usize] = pa / PAGE + i + 1;
        }
    }

    /// Find free physical pages in a row, from the top.
    fn find(&self, size: u32, align: u32, low: u32, high: u32) -> Option<u32> {
        let (size, align) = (size.div_ceil(PAGE) as usize, (align.max(PAGE) / PAGE) as usize);
        let (low, high) = ((low.div_ceil(PAGE)) as usize, (high / PAGE) as usize + (high % PAGE == PAGE - 1) as usize);
        let mut at = high.min(PAGES).checked_sub(size)? / align * align;
        loop {
            if at < low {
                return None;
            }
            match self.used[at..at + size].iter().position(|&u| u) {
                None => return Some((at * PAGE as usize) as u32),
                Some(i) => at = (at + i).checked_sub(size)? / align * align,
            }
        }
    }

    /// Find them from the bottom.
    fn find_low(&self, size: u32, align: u32, low: u32, high: u32) -> Option<u32> {
        let (size, align) = (size.div_ceil(PAGE) as usize, (align.max(PAGE) / PAGE) as usize);
        let end = ((high / PAGE) as usize + (high % PAGE == PAGE - 1) as usize).min(PAGES);
        let mut at = (low.div_ceil(PAGE) as usize).next_multiple_of(align);
        while at + size <= end {
            match self.used[at..at + size].iter().rposition(|&u| u) {
                None => return Some((at * PAGE as usize) as u32),
                Some(i) => at = (at + i + 1).next_multiple_of(align),
            }
        }
        None
    }

    /// Physical memory in one piece. `low` and `high` are the first and last
    /// address it may have. Returns the physical address.
    ///
    /// What titles ask for is at the top, as on the console, and everything else
    /// at the bottom: titles need hundreds of megabytes in one piece.
    pub fn allocate_physical(&mut self, size: u32, protect: u32, low: u32, high: u32, align: u32, system: bool) -> Option<u32> {
        let (page, view) = match protect {
            p if p & protect::PAGES_16MB != 0 => (0x100_0000, 0xC000_0000),
            p if p & protect::LARGE_PAGES != 0 => (LARGE, 0xA000_0000),
            _ => (PAGE, 0xE000_0000),
        };
        let size = size.checked_next_multiple_of(page).filter(|&s| s != 0 && s <= 0x2000_0000)?;
        // Addresses from 0xE0000000 on cannot reach the first page.
        let (find, lowest): (fn(&Self, _, _, _, _) -> _, _) = if system { (Self::find_low, PAGE) } else { (Self::find, SYSTEM_END) };
        let pa = find(self, size, align.max(page), low.max(lowest), high.min(0x1FFF_FFFF))?;
        self.take(pa, size);
        self.dirty.push((pa, size));
        self.physical.insert(pa, Physical { size, protect, view, system });
        Some(pa)
    }

    pub fn free_physical(&mut self, pa: u32) -> bool {
        let Some(p) = self.physical.remove(&pa) else { return false };
        self.give(pa, p.size);
        true
    }

    /// Reserve addresses. With `base` 0 the range is found in `area`.
    pub fn reserve(&mut self, area: Area, base: u32, size: u32, protect: u32, top_down: bool) -> Option<u32> {
        let size = size.checked_next_multiple_of(area.page).filter(|&s| s != 0)?;
        let base = if base != 0 {
            let base = base / area.page * area.page;
            (self.is_free(base, size) && base.checked_add(size)? <= MAPPED_END).then_some(base)?
        } else if top_down {
            let mut end = area.end;
            loop {
                let at = end.checked_sub(size).filter(|&a| a >= area.start)? / area.page * area.page;
                match self.regions.range(..end).next_back().filter(|r| r.0 + r.1.size > at) {
                    None => break at,
                    Some(r) => end = *r.0,
                }
            }
        } else {
            let mut at = area.start;
            loop {
                let end = at.checked_add(size).filter(|&e| e <= area.end)?;
                match self.regions.range(..end).next_back().filter(|r| r.0 + r.1.size > at) {
                    None => break at,
                    Some(r) => at = (r.0 + r.1.size).next_multiple_of(area.page),
                }
            }
        };
        let pages = vec![0; (size / area.page) as usize];
        self.regions.insert(base, Region { size, page: area.page, protect, pages, borrowed: false });
        Some(base)
    }

    /// Other addresses, one after the other, for pages of physical memory that
    /// are in use already. Releasing them leaves the pages as they are.
    pub fn map_again(&mut self, area: Area, pages: &[u32], protect: u32) -> Option<u32> {
        let base = self.reserve(Area { page: PAGE, ..area }, 0, pages.len() as u32 * PAGE, protect, false)?;
        for (ea, &pa) in (base..).step_by(PAGE as usize).zip(pages) {
            self.map(ea, pa, PAGE);
        }
        let region = self.regions.get_mut(&base)?;
        region.pages.fill(protect);
        region.borrowed = true;
        Some(base)
    }

    fn is_free(&self, base: u32, size: u32) -> bool {
        self.regions.range(..base.saturating_add(size)).next_back().is_none_or(|r| r.0 + r.1.size <= base)
    }

    /// The reserved range around `ea`.
    pub fn region(&self, ea: u32) -> Option<(u32, &Region)> {
        self.regions.range(..=ea).next_back().filter(|r| ea - r.0 < r.1.size).map(|r| (*r.0, r.1))
    }

    /// Put memory behind reserved addresses that have none yet.
    pub fn commit(&mut self, base: u32, size: u32, protect: u32) -> bool {
        let Some((start, region)) = self.region(base) else { return false };
        let page = region.page;
        let (first, last) = ((base - start) / page, (base - start + size).div_ceil(page));
        if last > region.pages.len() as u32 {
            return false;
        }
        let empty: Vec<u32> = (first..last).filter(|&i| region.pages[i as usize] == 0).collect();
        // Each goes into the lowest gap, which leaves the most in one piece.
        let mut from = if is_titles(start) { SYSTEM_END } else { 0 };
        for (n, &i) in empty.iter().enumerate() {
            let Some(pa) = self.find_low(page, page, from, 0x1FFF_FFFF) else {
                empty[..n].iter().for_each(|i| _ = self.decommit(start + i * page, page));
                return false;
            };
            from = pa + page;
            self.take(pa, page);
            self.dirty.push((pa, page));
            self.map(start + i * page, pa, page);
            self.regions.get_mut(&start).unwrap().pages[i as usize] = protect;
        }
        self.regions.get_mut(&start).unwrap().pages[first as usize..last as usize].fill(protect);
        true
    }

    /// Change what may be done with memory. It is only kept for those who ask.
    /// Returns what the first page had.
    pub fn set_protect(&mut self, base: u32, size: u32, protect: u32) -> Option<u32> {
        let Some((start, region)) = self.region(base) else {
            let part = self.physical.range_mut(..=physical_of(base)).next_back()?;
            return (physical_of(base) - part.0 < part.1.size).then(|| std::mem::replace(&mut part.1.protect, protect));
        };
        let first = ((base - start) / region.page) as usize;
        let last = ((base - start).checked_add(size)?.div_ceil(region.page) as usize).min(region.pages.len());
        let pages = &mut self.regions.get_mut(&start)?.pages[first..last.max(first + 1)];
        let old = pages[0];
        pages.iter_mut().filter(|p| **p != 0).for_each(|p| *p = protect);
        (old != 0).then_some(old)
    }

    /// Take the memory behind addresses away, and keep them reserved.
    pub fn decommit(&mut self, base: u32, size: u32) -> bool {
        let Some((start, region)) = self.region(base) else { return false };
        let (page, borrowed) = (region.page, region.borrowed);
        let (first, last) = ((base - start) / page, (base - start + size).div_ceil(page).min(region.pages.len() as u32));
        for i in first..last {
            if std::mem::take(&mut self.regions.get_mut(&start).unwrap().pages[i as usize]) != 0 {
                let ea = start + i * page;
                let pa = (self.table[(ea / PAGE) as usize] - 1) * PAGE;
                if !borrowed {
                    self.give(pa, page);
                }
                self.table[(ea / PAGE) as usize..((ea + page) / PAGE) as usize].fill(0);
            }
        }
        self.stale.push((start + first * page, (last - first) * page));
        true
    }

    /// Give back a whole reserved range. Returns its size.
    pub fn release(&mut self, base: u32) -> Option<u32> {
        let size = self.regions.get(&base)?.size;
        self.decommit(base, size);
        self.regions.remove(&base);
        Some(size)
    }

    /// How much there is and how it is used: all pages, the kernel's, then for
    /// the title and for the system {free pages, bytes of addresses, reserved
    /// ones, physical, pool, stack, program, heap, other, table and cache
    /// pages}, and the last page. What is not told apart here is 0.
    pub fn statistics(&self) -> [u32; 25] {
        let mut all = [0; 25];
        (all[0], all[1], all[24]) = (PAGES as u32, KERNEL_END % 0x2000_0000 / PAGE, PAGES as u32 - 1);
        let areas: [&[Area]; 2] = [&[TITLE_SMALL, TITLE_LARGE, TITLE_STACKS], &[SYSTEM_SMALL, SYSTEM_LARGE]];
        for ((section, areas), free) in all[2..24].as_chunks_mut::<11>().0.iter_mut().zip(areas).zip(self.free_pages) {
            section[0] = free;
            for area in areas {
                section[1] += area.end - area.start;
                for r in self.regions.range(area.start..area.end).map(|r| r.1) {
                    section[2] += r.size;
                    let pages = r.pages.iter().filter(|&&p| p != 0).count() as u32 * (r.page / PAGE);
                    section[if *area == TITLE_STACKS { 5 } else { 8 }] += pages;
                }
            }
        }
        // Whose these are is not kept.
        all[2 + 3] = self.physical.values().map(|p| p.size / PAGE).sum();
        all
    }

    /// Reserved addresses with memory behind them, wherever there is room.
    pub fn allocate(&mut self, area: Area, size: u32) -> Option<u32> {
        let base = self.reserve(area, 0, size, protect::READ_WRITE, false)?;
        if !self.commit(base, size.next_multiple_of(area.page), protect::READ_WRITE) {
            self.release(base);
            return None;
        }
        Some(base)
    }
}

/// Whether an address below 0xA0000000 is for titles and what they load. The
/// system's own programs are around them (observed).
fn is_titles(ea: u32) -> bool {
    const PROGRAMS: [std::ops::Range<u32>; 2] = [0x8200_0000..SYSTEM_ENCRYPTED.start, 0x9200_0000..MAPPED_END];
    TITLES.iter().any(|a| (a.start..a.end).contains(&ea)) || PROGRAMS.iter().any(|p| p.contains(&ea))
}

/// What the addresses from 0xA0000000 on stand for. Those from 0xE0000000 on
/// are one page further.
pub fn physical_of(ea: u32) -> u32 {
    (ea & 0x1FFF_FFFF) + if ea >= 0xE000_0000 { PAGE } else { 0 }
}

/// An address for physical memory in the given view.
pub fn view_of(pa: u32, view: u32) -> u32 {
    if view == 0xE000_0000 { view + (pa - PAGE) } else { view + pa }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committed_pages_have_memory_and_released_ones_do_not() {
        let mut m = Memory::default();
        let before = m.free_pages;
        let at = m.reserve(TITLE_LARGE, 0, 0x2_8000, protect::READ_WRITE, false).unwrap();
        assert_eq!((at, m.regions[&at].size), (0x4000_0000, 0x3_0000));
        assert!(m.translate(at).is_none(), "only reserved");
        assert!(m.commit(at + 0x1_0000, 1, protect::READ_WRITE));
        assert!(m.translate(at).is_none() && m.translate(at + 0x1_FFFF).is_some());
        assert_eq!((before[0] - m.free_pages[0], m.free_pages[1]), (16, before[1]));
        assert_eq!(m.release(at), Some(0x3_0000));
        assert!(m.translate(at + 0x1_0000).is_none());
        assert_eq!(m.free_pages, before);
    }

    #[test]
    fn more_memory_than_there_is_takes_none_of_it() {
        let mut m = Memory::default();
        let before = m.free_pages;
        let at = m.reserve(TITLE_LARGE, 0, 0x2FFF_0000, protect::READ_WRITE, false).unwrap();
        assert!(!m.commit(at, 0x2FFF_0000, protect::READ_WRITE));
        assert_eq!(m.free_pages, before);
        assert!(m.commit(at, LARGE, protect::READ_WRITE));
    }

    #[test]
    fn pages_can_have_a_second_address() {
        let mut m = Memory::default();
        let at = m.allocate(TITLE_SMALL, 3 * PAGE).unwrap();
        let [first, _, third] = [0, 1, 2].map(|i| m.translate(at + i * PAGE).unwrap().0 as u32);
        let free = m.free_pages;
        let again = m.map_again(SYSTEM_SMALL, &[third, first], protect::READ_WRITE).unwrap();
        assert_eq!([0, PAGE].map(|o| m.translate(again + o).unwrap().0 as u32), [third, first]);
        assert_eq!(m.release(again), Some(2 * PAGE));
        assert!(m.translate(again).is_none() && m.translate(at).is_some());
        assert_eq!(m.free_pages, free, "nothing was taken or given back");
    }

    #[test]
    fn large_pages_hold_only_what_follows_each_other() {
        let mut m = Memory::default();
        let at = m.allocate(TITLE_LARGE, 2 * LARGE).unwrap();
        let end = at + 2 * LARGE;
        let (pa, _) = m.translate(at + LARGE).unwrap();
        assert_eq!(m.page_of(at + LARGE + 0x1234), Some((at + LARGE, LARGE, pa)));
        assert_eq!(m.page_of(end), None);
        let small = m.reserve(TITLE_SMALL, 0, LARGE, protect::READ_WRITE, false).unwrap();
        for i in (0..3).rev() {
            assert!(m.commit(small + i * PAGE, PAGE, protect::READ_WRITE));
        }
        for i in 0..3 {
            let (pa, _) = m.translate(small + i * PAGE).unwrap();
            assert_eq!(m.page_of(small + i * PAGE + 4), Some((small + i * PAGE, PAGE, pa)));
        }
        assert_eq!(m.page_of(0xA123_4567), Some((0xA100_0000, 0x100_0000, 0x100_0000)));
        assert_eq!(m.page_of(0xE123_4567), Some((0xE100_0000, 0x100_0000, 0x100_1000)));
        // The last page of this view would be behind the end of memory.
        assert_eq!(m.page_of(0xFFFE_0000), Some((0xFFFE_0000, LARGE, 0x1FFE_1000)));
        assert_eq!(m.page_of(0xFFFF_F000), None);
    }

    #[test]
    fn ranges_do_not_overlap() {
        let mut m = Memory::default();
        let mut all: Vec<_> = [(0x5000, false), (0x1000, true), (0x1_0000, false), (0x3000, true)]
            .map(|(size, top)| (m.reserve(SYSTEM_SMALL, 0, size, 4, top).unwrap(), size))
            .into();
        all.sort();
        assert!(all.windows(2).all(|w| w[0].0 + w[0].1 <= w[1].0));
        let (taken, _) = all[1];
        assert!(m.reserve(SYSTEM_SMALL, taken, 0x1000, 4, false).is_none());
    }

    #[test]
    fn physical_memory_is_found_where_it_was_asked_for() {
        let mut m = Memory::default();
        let a = m.allocate_physical(0x1800, protect::READ_WRITE, 0, u32::MAX, 0x1000, false).unwrap();
        assert_eq!(a, 0x1FFF_E000);
        let b = m.allocate_physical(0x100, protect::READ_WRITE | protect::LARGE_PAGES, 0, 0xFFF_FFFF, 0, false).unwrap();
        assert_eq!(b, 0xFFF_0000);
        let c = m.allocate_physical(0x2000, protect::READ_WRITE | protect::LARGE_PAGES, 0x345_0001, u32::MAX, 0, true).unwrap();
        assert_eq!(c, 0x346_0000);
        assert_eq!(m.translate(view_of(a, 0xE000_0000) + 5).unwrap().0, a as u64 + 5);
        assert_eq!(m.translate(view_of(b, 0xA000_0000)).unwrap().0, b as u64);
        assert!(m.free_physical(a) && !m.free_physical(a));
        assert!(m.allocate_physical(0x3000_0000, protect::READ_WRITE, 0, u32::MAX, 0, false).is_none());
    }

    #[test]
    fn small_pieces_of_the_system_leave_room_for_a_titles_large_ones() {
        let mut m = Memory::default();
        for _ in 0..16 {
            m.allocate(SYSTEM_SMALL, 0x10_0000).unwrap();
            m.allocate_physical(0x1000, protect::READ_WRITE, 0, u32::MAX, 0, true).unwrap();
        }
        for size in [0x600_0000, 0x1100_0000] {
            assert!(m.allocate_physical(size, protect::READ_WRITE | protect::PAGES_16MB, 0, u32::MAX, 0, false).is_some());
        }
    }

    #[test]
    fn a_program_fills_the_gaps_that_others_left() {
        let mut m = Memory::default();
        let first = m.allocate(TITLE_SMALL, 0x100_0000).unwrap();
        m.allocate(SYSTEM_SMALL, 0x1000).unwrap();
        m.release(first);
        m.allocate(TITLE_SMALL, 0x180_0000).unwrap();
        assert!(m.allocate_physical(0x1C80_0000, protect::READ_WRITE, 0, u32::MAX, 0, false).is_some());
    }
}
