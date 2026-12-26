//! The 10 MB of embedded DRAM render targets live in: 2048 tiles of 80x16
//! 32-bit samples.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

pub const TILES: u32 = 2048;
const TILE_W: u32 = 80;
const TILE_H: u32 = 16;

pub struct Edram {
    // Atomics let the raster threads share it; each works on its own rows.
    words: Vec<AtomicU32>,
}

impl Default for Edram {
    fn default() -> Self {
        Edram { words: (0..TILES * TILE_W * TILE_H).map(|_| AtomicU32::new(0)).collect() }
    }
}

/// A surface in embedded DRAM, addressed in samples.
#[derive(Debug, Clone, Copy)]
pub struct Surface {
    pub base: u32,
    /// Row length in tiles.
    pub pitch: u32,
    /// 32-bit words per sample.
    pub words: u32,
    pub depth: bool,
}

impl Surface {
    /// `width` is the surface pitch in samples.
    pub fn new(base: u32, width: u32, words: u32, depth: bool) -> Surface {
        Surface { base, pitch: (width * words).div_ceil(TILE_W), words, depth }
    }

    fn index(&self, x: u32, y: u32) -> usize {
        let x = x * self.words;
        let tile = (self.base + y / TILE_H * self.pitch + x / TILE_W) % TILES;
        let mut col = x % TILE_W;
        if self.depth {
            // Depth tiles have their left and right halves exchanged.
            col = (col + TILE_W / 2) % TILE_W;
        }
        (tile * TILE_W * TILE_H + y % TILE_H * TILE_W + col) as usize
    }
}

impl Surface {
    /// Where a sample is for each pixel of the quad at `x`, `y` (both even),
    /// by the number of the sample. The samples of a quad are always in one
    /// half of a tile. `msaa` is log2 of the samples per pixel in x and y.
    pub fn quad(&self, x: u32, y: u32, msaa: (u32, u32)) -> impl Fn(usize) -> [u32; 4] + use<> {
        let first = self.index(x << msaa.0, y << msaa.1) as u32;
        let words = self.words;
        let (right, down) = (words << msaa.0, TILE_W << msaa.1);
        move |n| {
            let at = first + (n as u32 & ((1 << msaa.0) - 1)) * words + (n as u32 >> msaa.0) * TILE_W;
            [at, at + right, at + down, at + right + down]
        }
    }

    /// The tiles the rows of samples in `rows` are in: the first, and how
    /// many follow from there.
    pub fn tiles(&self, rows: std::ops::Range<u32>) -> (u32, u32) {
        let (top, end) = (rows.start / TILE_H, rows.end.div_ceil(TILE_H));
        ((self.base + top * self.pitch) % TILES, (end - top) * self.pitch)
    }
}

impl Edram {
    pub fn gather<const N: usize>(&self, at: &[u32; N]) -> [u32; N] {
        at.map(|i| self.words[i as usize].load(Relaxed))
    }

    pub fn scatter<const N: usize>(&self, at: &[u32; N], mask: u16, v: &[u32; N]) {
        for i in 0..N {
            if mask >> i & 1 != 0 {
                self.words[at[i] as usize].store(v[i], Relaxed);
            }
        }
    }

    pub fn load(&self, s: &Surface, x: u32, y: u32) -> u64 {
        let i = s.index(x, y);
        let lo = self.words[i].load(Relaxed) as u64;
        if s.words == 1 { lo } else { lo | (self.words[i + 1].load(Relaxed) as u64) << 32 }
    }

    pub fn store(&self, s: &Surface, x: u32, y: u32, v: u64) {
        let i = s.index(x, y);
        self.words[i].store(v as u32, Relaxed);
        if s.words == 2 {
            self.words[i + 1].store((v >> 32) as u32, Relaxed);
        }
    }
}

impl Edram {
    /// Store the same in every sample of a part of a row.
    pub fn fill_row(&self, s: &Surface, columns: std::ops::Range<u32>, y: u32, v: u64) {
        let half = TILE_W / 2 / s.words;
        let mut x = columns.start;
        while x < columns.end {
            // Half a tile lies in one piece.
            let end = (x / half * half + half).min(columns.end);
            let from = s.index(x, y);
            for (n, w) in self.words[from..from + ((end - x) * s.words) as usize].iter().enumerate() {
                w.store(if s.words == 2 && n & 1 != 0 { (v >> 32) as u32 } else { v as u32 }, Relaxed);
            }
            x = end;
        }
    }

    /// Replace everything with the bytes of little-endian words.
    pub fn fill(&self, bytes: &[u8]) {
        for (w, b) in self.words.iter().zip(bytes.as_chunks().0) {
            w.store(u32::from_le_bytes(*b), Relaxed);
        }
    }

    pub fn copy(&self) -> Vec<u32> {
        self.words.iter().map(|w| w.load(Relaxed)).collect()
    }
}

xe_state::state!(Edram { words });
