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
    /// [`Surface::index`] for a batch of one-word samples.
    pub fn indices<const N: usize>(&self, x: &[u32; N], y: &[u32; N]) -> [u32; N] {
        let mut out = [0; N];
        let half = if self.depth { TILE_W / 2 } else { 0 };
        for i in 0..N {
            // Division by 80, exact below 43690 (x is under 16384).
            let col = x[i] * 52429 >> 22;
            let tile = (self.base + y[i] / TILE_H * self.pitch + col) % TILES;
            out[i] = tile * TILE_W * TILE_H + y[i] % TILE_H * TILE_W + (x[i] - col * TILE_W + half) % TILE_W;
        }
        out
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
