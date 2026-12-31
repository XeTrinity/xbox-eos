//! Memory: the pool, addresses and physical memory.

use super::Table;
use crate::kernel::{Args, Kernel, Out, status};
use crate::memory::{
    Area, LARGE, PAGE, SYSTEM_ENCRYPTED, SYSTEM_LARGE, SYSTEM_SMALL, TITLE_ENCRYPTED, TITLE_LARGE, TITLE_SMALL, physical_of, protect,
    view_of,
};

/// What to do with addresses.
mod request {
    pub const COMMIT: u32 = 0x1000;
    pub const RESERVE: u32 = 0x2000;
    pub const DECOMMIT: u32 = 0x4000;
    pub const RELEASE: u32 = 0x8000;
    pub const RESET: u32 = 0x8_0000;
    pub const TOP_DOWN: u32 = 0x10_0000;
    pub const LARGE_PAGES: u32 = 0x2000_0000;
}

pub(super) const TABLE: Table = &[
    (0x09, "ExAllocatePool", |k, a| k.pool(a[0]).unwrap_or(0).into()),
    (0x0A, "ExAllocatePoolWithTag", |k, a| k.pool(a[0]).unwrap_or(0).into()),
    // (size, name, whose it is)
    (0x0B, "ExAllocatePoolTypeWithTag", |k, a| {
        let Some(at) = k.pool(a[0]) else { return 0.into() };
        if is_systems(k, a[2]) {
            k.pool.systems.insert(at);
        }
        at.into()
    }),
    (0x30A, "MmGetPoolPagesType", |k, a| if k.pool.systems.contains(&a[0]) { 2 } else { 1 }.into()),
    (0x0F, "ExFreePool", |k, a| {
        if a[0] != 0 && !k.free(a[0]) {
            return Out::Stop("this is not from the pool".into());
        }
        Out::Nothing
    }),
    (0xB9, "MmAllocatePhysicalMemory", |k, a| physical(k, a[0], a[1], a[2], 0, u32::MAX, 0)),
    (0xBA, "MmAllocatePhysicalMemoryEx", |k, a| physical(k, a[0], a[1], a[2], a[3], a[4], a[5])),
    (0xBD, "MmFreePhysicalMemory", |k, a| {
        if !k.memory.free_physical(physical_of(a[1])) {
            return Out::Stop("this memory was not given out".into());
        }
        Out::Nothing
    }),
    // (address, whether it stays when the title ends)
    (0xC3, "MmPersistPhysicalMemoryAllocation", |k, a| {
        let Some(p) = k.memory.physical.get_mut(&physical_of(a[0])) else { return status::INVALID_PARAMETER.into() };
        p.system |= a[1] != 0;
        status::SUCCESS.into()
    }),
    (0xBE, "MmGetPhysicalAddress", |k, a| (k.memory.translate(a[0]).map_or(0, |p| p.0) as u32).into()),
    // (kind of bus, physical address, size, protection). Titles map what they
    // share with the sound hardware, which lies in ordinary memory.
    (0xC2, "MmMapIoSpace", |_, a| match a[1].checked_add(a[2]) {
        Some(end) if end <= 0x2000_0000 => view_of(a[1], 0xA000_0000).into(),
        _ => Out::Stop("this is no memory".into()),
    }),
    (0xC5, "MmQueryAllocationSize", |k, a| {
        let size = k.memory.physical.get(&physical_of(a[0])).map(|p| p.size);
        size.or(k.memory.region(a[0]).map(|r| r.1.size)).unwrap_or(0).into()
    }),
    (0xC4, "MmQueryAddressProtect", |k, a| {
        let page = k.memory.region(a[0]).map(|(base, r)| r.pages[((a[0] - base) / r.page) as usize]);
        page.or(k.memory.physical.range(..=physical_of(a[0])).next_back().map(|p| p.1.protect)).unwrap_or(0).into()
    }),
    (0xC6, "MmQueryStatistics", |k, a| {
        // The Xenia project describes the record (`MM_QUERY_STATISTICS_RESULT`).
        const SIZE: u32 = 0x68;
        let size = k.r32(a[0]);
        if size < SIZE {
            return status::BUFFER_TOO_SMALL.into();
        }
        k.fill(a[0], size, 0);
        k.words(a[0], &[&[size], &k.memory.statistics()[..]].concat());
        status::SUCCESS.into()
    }),
    (0x38D, "MmResetLowestAvailablePages", |k, a| {
        // How few pages were free since the last time, for the title and for
        // the system. The other two are 0 (observed), and xam does not ask for
        // them before 17489.
        const FOUR: u32 = 17489;
        let [title, system] = std::mem::replace(&mut k.memory.fewest_pages, k.memory.free_pages);
        let asked = if k.update.version >> 8 & 0xFFFF < FOUR { 2 } else { 4 };
        [title, system, 0, 0].into_iter().take(asked).enumerate().for_each(|(i, n)| k.w32(a[i], n));
        status::SUCCESS.into()
    }),
    (0x2A4, "KeGetImagePageTableEntry", |k, a| {
        // As the processor's page table has it: where the page is, and in the
        // lowest bits who may do what with it. 0 for pages of no program.
        const WRITABLE: u32 = 2;
        const READ_ONLY: u32 = 3;
        let Some(writable) = k.is_writable(a[0]) else { return 0.into() };
        let page = k.memory.translate(a[0]).map_or(0, |p| p.0 as u32 & !0xFFF);
        (page | if writable { WRITABLE } else { READ_ONLY }).into()
    }),
    (0xCC, "NtAllocateVirtualMemory", allocate),
    (0xDC, "NtFreeVirtualMemory", |k, a| {
        let (base, size) = (k.r32(a[0]), k.r32(a[1]));
        let freed = if a[2] & request::RELEASE != 0 {
            k.memory.release(base).inspect(|_| k.w32(a[0], base))
        } else if a[2] & request::DECOMMIT != 0 {
            let whole = k.memory.region(base).map_or(0, |(start, r)| r.size - (base - start));
            let size = if size == 0 { whole } else { size };
            k.memory.decommit(base, size).then_some(size)
        } else {
            None
        };
        let Some(size) = freed else { return status::INVALID_PARAMETER.into() };
        k.w32(a[1], size);
        status::SUCCESS.into()
    }),
    (0xE1, "NtProtectVirtualMemory", |k, a| {
        // (address, size, protection, out: what it was)
        let (base, size) = (k.r32(a[0]), k.r32(a[1]));
        let Some(old) = k.memory.set_protect(base, size, a[2]) else { return status::INVALID_PARAMETER.into() };
        k.w32(a[3], old);
        status::SUCCESS.into()
    }),
    (0xC7, "MmSetAddressProtect", |k, a| {
        k.memory.set_protect(a[0], a[1], a[2]);
        Out::Nothing
    }),
    (0xBF, "MmIsAddressValid", |k, a| k.memory.translate(a[0]).is_some().into()),
    // Give pages that lie anywhere addresses that follow each other: (always
    // 0, a list of their addresses, bytes, whether only to read). What the
    // second one takes is what the first one gave (observed).
    (0xC0, "MmLockAndMapSegmentArray", |k, a| {
        const JUST_READ: u32 = 0x1000 | protect::READ_ONLY;
        let mut pages = Vec::new();
        for i in 0..a[2].div_ceil(PAGE) {
            let page = k.r32(a[1] + 4 * i);
            match k.memory.translate(page) {
                Some((pa, _)) => pages.push(pa as u32),
                None => return Out::Stop(format!("nothing is at address {page:#x}")),
            }
        }
        let protect = if a[3] != 0 { JUST_READ } else { protect::READ_WRITE };
        k.memory.map_again(SYSTEM_SMALL, &pages, protect).unwrap_or(0).into()
    }),
    (0xC9, "MmUnlockAndUnmapSegmentArray", |k, a| {
        if !k.memory.regions.get(&a[0]).is_some_and(|r| r.borrowed) {
            return Out::Stop("this was not given out".into());
        }
        k.memory.release(a[0]);
        status::SUCCESS.into()
    }),
    // A list is {first, how many: u16, how often it changed: u16} (from the
    // Xenia project, `X_SLIST_HEADER`).
    (0x2B, "InterlockedFlushSList", |k, a| {
        let (first, count) = (k.r32(a[0]), k.r32(a[0] + 4));
        k.words(a[0], &[0, count.wrapping_add(1) & 0xFFFF]);
        first.into()
    }),
    (0x2C, "InterlockedPopEntrySList", |k, a| {
        let (first, count) = (k.r32(a[0]), k.r32(a[0] + 4));
        if first != 0 {
            let next = k.r32(first);
            k.words(a[0], &[next, (count >> 16).wrapping_sub(1) << 16 | count.wrapping_add(1) & 0xFFFF]);
        }
        first.into()
    }),
    (0x2D, "InterlockedPushEntrySList", |k, a| {
        let (first, count) = (k.r32(a[0]), k.r32(a[0] + 4));
        k.w32(a[1], first);
        k.words(a[0], &[a[1], (count >> 16).wrapping_add(1) << 16 | count.wrapping_add(1) & 0xFFFF]);
        first.into()
    }),
    (0xEE, "NtQueryVirtualMemory", |k, a| {
        const FREE: u32 = 0x1_0000;
        const PRIVATE: u32 = 0x2_0000;
        let Some((base, r)) = k.memory.region(a[0]) else {
            k.words(a[1], &[a[0] & !0xFFF, 0, 0, 0x1000, FREE, protect::NO_ACCESS, 0]);
            return status::SUCCESS.into();
        };
        // As many pages as are the same as the first.
        let first = ((a[0] - base) / r.page) as usize;
        let same = r.pages[first..].iter().take_while(|&&p| p == r.pages[first]).count() as u32;
        let state = if r.pages[first] != 0 { request::COMMIT } else { request::RESERVE };
        let words = [base + first as u32 * r.page, base, r.protect, same * r.page, state, r.pages[first], PRIVATE];
        k.words(a[1], &words);
        status::SUCCESS.into()
    }),
    (0x28A, "NtAllocateEncryptedMemory", |k, a| {
        // (whose, size, out)
        if a[1] == 0 {
            return status::INVALID_PARAMETER.into();
        }
        let area = encrypted(k, a[0]);
        match k.memory.allocate(area, a[1]) {
            Some(at) => {
                k.w32(a[2], at);
                status::SUCCESS.into()
            }
            None => status::NO_MEMORY.into(),
        }
    }),
    (0x28B, "NtFreeEncryptedMemory", |k, a| {
        // (whose, address)
        let area = encrypted(k, a[0]);
        if a[1] % area.page != 0 {
            return status::NOT_AT_BASE.into();
        }
        let freed = (area.start..area.end).contains(&a[1]) && k.memory.release(a[1]).is_some();
        if freed { status::SUCCESS } else { status::INVALID_PARAMETER }.into()
    }),
];

/// `whose` is 0 for the process that calls, 1 for the title, 2 for the system.
fn is_systems(k: &mut Kernel, whose: u32) -> bool {
    whose == 2 || whose == 0 && k.me().system
}

/// Where memory is that the console keeps encrypted. Here it is like any other.
fn encrypted(k: &mut Kernel, whose: u32) -> Area {
    if is_systems(k, whose) { SYSTEM_ENCRYPTED } else { TITLE_ENCRYPTED }
}

fn physical(k: &mut Kernel, whose: u32, size: u32, protect: u32, low: u32, high: u32, align: u32) -> Out {
    let system = is_systems(k, whose);
    let Some(pa) = k.memory.allocate_physical(size, protect, low, high, align, system) else { return 0.into() };
    view_of(pa, k.memory.physical[&pa].view).into()
}

/// (address, size, what to do, protection, whether it is for the system)
fn allocate(k: &mut Kernel, a: &Args) -> Out {
    let (base, size, what, prot) = (k.r32(a[0]), k.r32(a[1]), a[2], a[3]);
    if size == 0 || what & (request::COMMIT | request::RESERVE | request::RESET) == 0 {
        return status::INVALID_PARAMETER.into();
    }
    if what & request::RESET != 0 {
        return status::SUCCESS.into();
    }
    let system = k.me().system;
    let area = match (what & request::LARGE_PAGES != 0, system) {
        (false, false) => TITLE_SMALL,
        (false, true) => SYSTEM_SMALL,
        (true, false) => TITLE_LARGE,
        (true, true) => SYSTEM_LARGE,
    };
    let inside = base != 0 && k.memory.region(base).is_some();
    let start = if inside {
        if what & request::RESERVE != 0 {
            return status::CONFLICTING_ADDRESSES.into();
        }
        base
    } else {
        let area = if base >= TITLE_LARGE.start { Area { page: LARGE, ..area } } else { area };
        match k.memory.reserve(area, base, size, prot, what & request::TOP_DOWN != 0) {
            Some(at) => at,
            None => return status::NO_MEMORY.into(),
        }
    };
    let page = k.memory.region(start).map_or(1, |r| r.1.page);
    let first = start / page * page;
    let size = (start - first + size).next_multiple_of(page);
    if what & request::COMMIT != 0 && !k.memory.commit(first, size, prot) {
        if !inside {
            k.memory.release(first);
        }
        return status::NO_MEMORY.into();
    }
    k.w32(a[0], first);
    k.w32(a[1], size);
    status::SUCCESS.into()
}
