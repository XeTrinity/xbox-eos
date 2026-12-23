//! Which memory recompiled code came from, so that stores to it are
//! noticed. Tracked in 128-byte lines, the CPU's cache line and the unit
//! programs flush after changing code.
//!
//! Tradeoff: only the CPU's own stores and icbi count. A device writing
//! code over code that already ran would go unnoticed until the icbi the
//! CPU needs anyway.

use std::io::{Read, Result, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::*};

use crate::phys;

/// Memory code can be compiled from: RAM, then SRAM.
pub const SIZE: u64 = phys::RAM_SIZE + phys::SRAM_SIZE;

pub struct CodeMap {
    /// A bit per line, a word per 4 KB page.
    lines: Arc<[AtomicU32]>,
    /// Lines written since the recompiler last looked.
    pub stale: Vec<u32>,
    /// Changes when memory has been replaced as a whole.
    pub epoch: u64,
}

impl Default for CodeMap {
    fn default() -> Self {
        CodeMap { lines: (0..SIZE >> 12).map(|_| AtomicU32::new(0)).collect(), stale: Vec::new(), epoch: 0 }
    }
}

impl CodeMap {
    pub fn shared(&self) -> Arc<[AtomicU32]> {
        self.lines.clone()
    }

    /// Record compiled lines of the page at `at`. True if the page had
    /// none before.
    pub fn add(&mut self, at: u32, lines: u32) -> bool {
        self.lines[(at >> 12) as usize].fetch_or(lines, Relaxed) == 0
    }

    pub fn in_page(&self, at: u32) -> bool {
        self.lines[(at >> 12) as usize].load(Relaxed) != 0
    }

    /// `len` bytes at `at`, inside one page, have changed.
    #[inline]
    pub fn written(&mut self, at: u32, len: usize) {
        if self.in_page(at) {
            self.hit(at, len);
        }
    }

    #[cold]
    fn hit(&mut self, at: u32, len: usize) {
        let page = at & !0xFFF;
        for line in (at & 0xFFF) >> 7..=((at & 0xFFF) + len as u32 - 1).min(0xFFF) >> 7 {
            let bit = 1 << line;
            if self.lines[(at >> 12) as usize].fetch_and(!bit, Relaxed) & bit != 0 {
                self.stale.push(page | line << 7);
            }
        }
    }

    pub fn clear(&mut self) {
        self.lines.iter().for_each(|l| l.store(0, Relaxed));
        self.stale.clear();
    }
}

/// Not saved, but whatever was compiled is about other memory after a load.
impl xe_state::State for CodeMap {
    fn save(&self, _: &mut dyn Write) -> Result<()> {
        Ok(())
    }
    fn load(&mut self, _: &mut dyn Read) -> Result<()> {
        self.clear();
        self.epoch += 1;
        Ok(())
    }
}
