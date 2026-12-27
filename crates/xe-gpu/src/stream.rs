//! Arrays in memory that vertex shaders write to. `host/stream.wgsl` does the
//! same on the graphics card.
//!
//! The game puts one in a float constant, and a shader exports that constant
//! with the number of an element added to its second component. Three
//! components have exponent bits around whole numbers, so that adding to them
//! as floats is adding to the number. The layout is as Xenia documents it for
//! "memexport".

use crate::format::{self, Endian};

pub struct Stream {
    base: u32,
    first: u32,
    room: u32,
    format: u8,
    number: u32,
    /// Red and blue change places.
    swap: bool,
    endian: Endian,
}

/// One element that goes to memory.
pub struct Store {
    pub at: usize,
    pub size: u32,
    pub endian: Endian,
    pub value: u128,
}

impl Stream {
    /// None if the words are something else.
    pub fn new(w: [u32; 4]) -> Option<Stream> {
        let format = (w[2] >> 8 & 63) as u8;
        let valid = w[0] >> 30 == 1 && w[1] >> 23 == 0x96 && w[3] >> 23 == 0x96;
        format::export(format, 0, [0.0; 4]).filter(|_| valid)?;
        Some(Stream {
            base: w[0] << 2,
            first: w[1] & 0x7F_FFFF,
            room: w[3] & 0x7F_FFFF,
            format,
            number: w[2] >> 16 & 7,
            swap: w[2] >> 19 & 1 != 0,
            endian: Endian::new(w[2] & 7),
        })
    }

    /// Start and length of all of it.
    pub fn range(&self) -> (usize, usize) {
        ((self.base & 0x1FFF_FFFF) as usize, self.room as usize * format::block(self.format).bytes as usize)
    }

    /// Element `n` from the first. None past the end.
    pub fn store(&self, n: u32, [r, g, b, a]: [f32; 4]) -> Option<Store> {
        let n = self.first + n;
        let v = if self.swap { [b, g, r, a] } else { [r, g, b, a] };
        let (value, size) = format::export(self.format, self.number, v).filter(|_| n < self.room)?;
        Some(Store { at: (self.base.wrapping_add(n * size) & 0x1FFF_FFFF) as usize, size, endian: self.endian, value })
    }
}

impl Store {
    pub fn write(&self, ram: &mut [u8]) {
        let (start, size) = (self.at & !3, self.size as usize);
        if let Some(mem) = ram.get_mut(start..start + size.max(4)) {
            self.endian.put(mem, self.at & 3, &self.value.to_le_bytes()[..size]);
        }
    }
}
