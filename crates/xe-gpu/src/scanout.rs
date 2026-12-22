//! Reading a finished frame out of memory the way the display does.

use crate::fetch::{bytes, tiled_2d};

/// The front buffer as the display controller is programmed to show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Front {
    pub base: u32,
    /// Row length in pixels.
    pub pitch: u32,
    pub width: u32,
    pub height: u32,
    /// 10 bits per channel instead of 8.
    pub deep: bool,
}

impl Front {
    /// Packed RGBA, 8 bits per channel. Front buffers are always tiled,
    /// with blue in the lowest bits.
    pub fn read(&self, ram: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity((self.width * self.height * 4) as usize);
        for y in 0..self.height {
            for x in 0..self.width {
                let at = self.base.wrapping_add(tiled_2d(x, y, self.pitch, 2));
                let v = u32::from_le_bytes(bytes(ram, at));
                let c = |n: u32| if self.deep { v >> (10 * n + 2) } else { v >> (8 * n) } as u8;
                out.extend([c(2), c(1), c(0), 255]);
            }
        }
        out
    }
}
