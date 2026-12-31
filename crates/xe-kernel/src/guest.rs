//! Reading and writing memory the way programs see it.

use xe_cpu::Bus;
use xe_machine::dma::{Dma, Shared};

use crate::kernel::Kernel;
use crate::memory::PAGE;

/// Text longer than this is not a name or a message.
const LONGEST: usize = 0x1000;

impl Kernel {
    /// Copy from memory. Where nothing is mapped reads as 0, and the call
    /// that did it then stops the machine; see [`Kernel::fault`].
    pub fn read(&mut self, ea: u32, out: &mut [u8]) {
        let mut done = 0;
        while done < out.len() {
            let at = ea.wrapping_add(done as u32);
            let n = (out.len() - done).min((PAGE - at % PAGE) as usize);
            let part = &mut out[done..done + n];
            let ok = match self.memory.translate(at) {
                Some((pa, _)) if pa < 0x2000_0000 => {
                    let soc = &mut self.machine.soc;
                    let mut shared = Shared { ram: &mut soc.ram, graphics: &mut soc.gpu.renderer };
                    shared.get(pa as usize..pa as usize + n).map(|b| part.copy_from_slice(b)).is_some()
                }
                Some((pa, _)) => self.machine.soc.read(pa, part).is_ok(),
                None => false,
            };
            if !ok {
                part.fill(0);
                self.fault.get_or_insert(at);
            }
            done += n;
        }
    }

    pub fn write(&mut self, ea: u32, data: &[u8]) {
        let mut done = 0;
        while done < data.len() {
            let at = ea.wrapping_add(done as u32);
            let n = (data.len() - done).min((PAGE - at % PAGE) as usize);
            let ok = self.memory.translate(at).is_some_and(|(pa, _)| self.machine.soc.write(pa, &data[done..done + n]).is_ok());
            if !ok {
                self.fault.get_or_insert(at);
            }
            done += n;
        }
    }

    pub fn bytes(&mut self, ea: u32, len: usize) -> Vec<u8> {
        let mut b = vec![0; len];
        self.read(ea, &mut b);
        b
    }

    pub fn fill(&mut self, ea: u32, len: u32, value: u8) {
        let page = [value; PAGE as usize];
        for at in (0..len).step_by(PAGE as usize) {
            self.write(ea.wrapping_add(at), &page[..(len - at).min(PAGE) as usize]);
        }
    }

    pub fn r8(&mut self, ea: u32) -> u8 {
        let mut b = [0; 1];
        self.read(ea, &mut b);
        b[0]
    }

    pub fn r16(&mut self, ea: u32) -> u16 {
        let mut b = [0; 2];
        self.read(ea, &mut b);
        u16::from_be_bytes(b)
    }

    pub fn r32(&mut self, ea: u32) -> u32 {
        let mut b = [0; 4];
        self.read(ea, &mut b);
        u32::from_be_bytes(b)
    }

    pub fn r64(&mut self, ea: u32) -> u64 {
        let mut b = [0; 8];
        self.read(ea, &mut b);
        u64::from_be_bytes(b)
    }

    pub fn w8(&mut self, ea: u32, v: u8) {
        self.write(ea, &[v]);
    }

    pub fn w16(&mut self, ea: u32, v: u16) {
        self.write(ea, &v.to_be_bytes());
    }

    pub fn w32(&mut self, ea: u32, v: u32) {
        self.write(ea, &v.to_be_bytes());
    }

    pub fn w64(&mut self, ea: u32, v: u64) {
        self.write(ea, &v.to_be_bytes());
    }

    /// Write to a place the caller may have left out.
    pub fn w32_opt(&mut self, ea: u32, v: u32) {
        if ea != 0 {
            self.w32(ea, v);
        }
    }

    /// Text that ends with a 0, without the 0.
    pub fn text(&mut self, ea: u32) -> Vec<u8> {
        let mut out = Vec::new();
        while out.len() < LONGEST {
            let at = ea.wrapping_add(out.len() as u32);
            let part = self.bytes(at, (32 - at % 32) as usize);
            let end = part.iter().position(|&b| b == 0);
            out.extend(&part[..end.unwrap_or(part.len())]);
            if end.is_some() || self.fault.is_some() {
                break;
            }
        }
        out
    }

    pub fn string(&mut self, ea: u32) -> String {
        latin(&self.text(ea))
    }

    /// Text of 16-bit characters that ends with a 0, without the 0.
    pub fn wide(&mut self, ea: u32) -> Vec<u16> {
        let mut out = Vec::new();
        while out.len() < LONGEST && self.fault.is_none() {
            match self.r16(ea.wrapping_add(2 * out.len() as u32)) {
                0 => break,
                c => out.push(c),
            }
        }
        out
    }

    /// What an `ANSI_STRING` holds: {length: u16, size: u16, buffer}.
    pub fn counted(&mut self, ea: u32) -> Vec<u8> {
        let (len, at) = (self.r16(ea), self.r32(ea + 4));
        self.bytes(at, len as usize)
    }

    /// The words of a list head that points to itself: an empty list.
    pub fn empty_list(&mut self, ea: u32) {
        self.w32(ea, ea);
        self.w32(ea + 4, ea);
    }

    /// Put a 24-byte or shorter record of words in memory.
    pub fn words(&mut self, ea: u32, words: &[u32]) {
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_be_bytes()).collect();
        self.write(ea, &bytes);
    }

    /// Clear new memory, and have the processors forget mappings that are gone.
    pub fn tidy(&mut self) {
        for (pa, size) in std::mem::take(&mut self.memory.dirty) {
            let soc = &mut self.machine.soc;
            let mut shared = Shared { ram: &mut soc.ram, graphics: &mut soc.gpu.renderer };
            if let Some(b) = shared.get_mut(pa as usize..(pa + size) as usize) {
                b.fill(0);
                (pa..pa + size).step_by(PAGE as usize).for_each(|page| soc.code.written(page, PAGE as usize));
            }
        }
        for (ea, size) in std::mem::take(&mut self.memory.stale) {
            for page in (ea as u64..ea as u64 + size as u64).step_by(PAGE as usize) {
                self.machine.cpus.iter_mut().for_each(|c| c.tlb_invalidate(page));
            }
        }
    }
}

/// Bytes as text. Names are plain ASCII; others must still not be lost.
pub fn latin(bytes: &[u8]) -> String {
    bytes.iter().map(|&b| b as char).collect()
}
