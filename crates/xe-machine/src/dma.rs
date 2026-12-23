//! Memory as devices reach it. With a graphics card drawing, some of what
//! belongs in memory may still be on the card, and the card has copies of
//! other parts; both have to hear about accesses.

use std::ops::Range;

use xe_gpu::Graphics;

pub trait Dma {
    fn get(&mut self, r: Range<usize>) -> Option<&[u8]>;
    fn get_mut(&mut self, r: Range<usize>) -> Option<&mut [u8]>;
    /// All of memory, for a device that has first asked for each range it
    /// uses with `get` or `get_mut`.
    fn raw(&mut self) -> &mut [u8];
}

/// Plain memory, for tests.
impl Dma for Vec<u8> {
    fn get(&mut self, r: Range<usize>) -> Option<&[u8]> {
        self.as_slice().get(r)
    }
    fn get_mut(&mut self, r: Range<usize>) -> Option<&mut [u8]> {
        self.as_mut_slice().get_mut(r)
    }
    fn raw(&mut self) -> &mut [u8] {
        self
    }
}

/// The machine's memory.
pub struct Shared<'a> {
    pub ram: &'a mut [u8],
    pub graphics: &'a mut Graphics,
}

impl Dma for Shared<'_> {
    fn get(&mut self, r: Range<usize>) -> Option<&[u8]> {
        if r.end <= self.ram.len() {
            self.graphics.before_read(r.start, r.len(), self.ram);
        }
        self.ram.get(r)
    }
    fn get_mut(&mut self, r: Range<usize>) -> Option<&mut [u8]> {
        if r.end <= self.ram.len() {
            self.graphics.before_write(r.start, r.len(), self.ram);
        }
        self.ram.get_mut(r)
    }
    fn raw(&mut self) -> &mut [u8] {
        self.ram
    }
}
