//! The physical address map of the Xenon SoC as the boot chain sees it.
//!
//! Addresses here are physical (what the CPU puts on the bus after HRMOR /
//! translation, with the top four bits of the effective address dropped).

use std::collections::BTreeMap;

use xe_cpu::{Bus, BusFault};

/// Physical address regions.
pub mod phys {
    /// Main memory, 512 MB.
    pub const RAM: u64 = 0;
    pub const RAM_SIZE: u64 = 512 << 20;
    /// CPU boot ROM (1BL). Not available: the boot harness stands in for it.
    pub const ROM: u64 = 0x200_0000_0000;
    pub const ROM_SIZE: u64 = 0x8000;
    /// On-die SRAM the early bootloaders run in.
    pub const SRAM: u64 = 0x200_0001_0000;
    pub const SRAM_SIZE: u64 = 0x1_0000;
    /// eFuse rows, one 64-bit row every 0x200 bytes.
    pub const FUSES: u64 = 0x200_0002_0000;
    pub const FUSES_SIZE: u64 = 12 * 0x200;
    /// Hardware random number generator: each 64-bit read returns fresh bits.
    pub const RNG: u64 = 0x200_0002_6000;
    pub const RNG_SIZE: u64 = 0x100;
    /// POST code register: boot code writes progress codes in the top byte.
    pub const POST: u64 = 0x200_0006_1010;
    /// The NAND flash, memory-mapped read-only.
    pub const NAND: u64 = 0x200_C800_0000;
    pub const NAND_WINDOW: u64 = 0x0400_0000;
    /// Southbridge / PCI device registers (SMC, NAND controller, ...).
    pub const SOUTHBRIDGE: u64 = 0x200_EA00_0000;
    pub const SOUTHBRIDGE_SIZE: u64 = 0x0100_0000;
}

/// One logged device-register access.
#[derive(Debug, Clone)]
pub struct MmioAccess {
    pub addr: u64,
    pub size: usize,
    pub write: bool,
    pub value: u64,
}

pub struct Soc {
    pub ram: Vec<u8>,
    pub sram: Vec<u8>,
    pub fuses: [u64; 12],
    /// Logical (spare-stripped) NAND contents.
    pub nand: Vec<u8>,
    /// When set, reads/writes to unmodeled registers stop the machine.
    pub strict: bool,
    /// Unmodeled registers that read as fixed values and swallow writes
    /// (filled in as boot code reveals what it expects).
    pub stub_regs: BTreeMap<u64, u64>,
    pub mmio_log: Vec<MmioAccess>,
    /// RNG state (xorshift; deterministic so runs are reproducible).
    pub rng_state: u64,
    /// Every POST code written, in order.
    pub post: Vec<u8>,
    /// Register blocks modeled as plain latches (writes stored, reads
    /// return the last value written, default 0), every access logged.
    /// For on-die blocks whose function is not known yet.
    pub latch_regions: Vec<(u64, u64, &'static str)>,
    pub latches: BTreeMap<u64, u64>,
}

impl Soc {
    pub fn new(nand: Vec<u8>, fuses: [u64; 12]) -> Self {
        Soc {
            ram: vec![0; phys::RAM_SIZE as usize],
            sram: vec![0; phys::SRAM_SIZE as usize],
            fuses,
            nand,
            strict: true,
            stub_regs: BTreeMap::new(),
            mmio_log: Vec::new(),
            rng_state: 0x9E37_79B9_7F4A_7C15,
            post: Vec::new(),
            // On-die register space above the fuses/RNG. POST is handled
            // before this. Narrowed into real devices as their behavior is
            // learned.
            latch_regions: vec![(
                phys::FUSES + phys::FUSES_SIZE,
                0x200_0010_0000 - (phys::FUSES + phys::FUSES_SIZE),
                "on-die registers above the fuses",
            )],
            latches: BTreeMap::new(),
        }
    }

    /// Read without side effects (for traces and debuggers).
    pub fn peek_u32(&self, addr: u64) -> Option<u32> {
        let (mem, off) = self.backing(addr)?;
        mem.get(off..off + 4).map(|b| u32::from_be_bytes(b.try_into().unwrap()))
    }

    fn backing(&self, addr: u64) -> Option<(&[u8], usize)> {
        if addr < phys::RAM + phys::RAM_SIZE {
            return Some((&self.ram, addr as usize));
        }
        if (phys::SRAM..phys::SRAM + phys::SRAM_SIZE).contains(&addr) {
            return Some((&self.sram, (addr - phys::SRAM) as usize));
        }
        if (phys::NAND..phys::NAND + phys::NAND_WINDOW).contains(&addr) {
            return Some((&self.nand, (addr - phys::NAND) as usize));
        }
        None
    }

    fn fuse_read(&self, addr: u64, buf: &mut [u8]) -> bool {
        let off = addr - phys::FUSES;
        let row = (off / 0x200) as usize;
        let within = (off % 0x200) as usize;
        if row >= 12 || within + buf.len() > 8 {
            return false;
        }
        let bytes = self.fuses[row].to_be_bytes();
        buf.copy_from_slice(&bytes[within..within + buf.len()]);
        true
    }

    fn latch_region(&self, addr: u64) -> bool {
        self.latch_regions.iter().any(|&(b, l, _)| addr >= b && addr - b < l)
    }

    fn mmio(&mut self, addr: u64, buf: &mut [u8], write: bool, data: &[u8]) -> Result<(), BusFault> {
        let size = buf.len().max(data.len());
        let fault = BusFault { addr, size: size as u8, write };
        if self.latch_region(addr) && size <= 8 {
            let value = if write {
                let mut b = [0u8; 8];
                b[8 - size..].copy_from_slice(data);
                let v = u64::from_be_bytes(b);
                self.latches.insert(addr, v);
                v
            } else {
                let v = self.latches.get(&addr).copied().unwrap_or(0);
                buf.copy_from_slice(&v.to_be_bytes()[8 - size..]);
                v
            };
            self.mmio_log.push(MmioAccess { addr, size, write, value });
            return Ok(());
        }
        let value = if write {
            let mut b = [0u8; 8];
            b[8 - data.len().min(8)..].copy_from_slice(&data[..data.len().min(8)]);
            u64::from_be_bytes(b)
        } else {
            match self.stub_regs.get(&addr) {
                Some(&v) => {
                    let b = v.to_be_bytes();
                    buf.copy_from_slice(&b[8 - buf.len()..]);
                    v
                }
                None if self.strict => return Err(fault),
                None => {
                    buf.fill(0);
                    0
                }
            }
        };
        if write && self.strict && !self.stub_regs.contains_key(&addr) {
            return Err(fault);
        }
        self.mmio_log.push(MmioAccess { addr, size, write, value });
        Ok(())
    }
}

impl Bus for Soc {
    fn read(&mut self, addr: u64, buf: &mut [u8]) -> Result<(), BusFault> {
        let n = buf.len();
        let fault = BusFault { addr, size: n as u8, write: false };
        if addr + n as u64 <= phys::RAM + phys::RAM_SIZE {
            buf.copy_from_slice(&self.ram[addr as usize..addr as usize + n]);
            return Ok(());
        }
        if addr >= phys::SRAM && addr + n as u64 <= phys::SRAM + phys::SRAM_SIZE {
            let o = (addr - phys::SRAM) as usize;
            buf.copy_from_slice(&self.sram[o..o + n]);
            return Ok(());
        }
        if (phys::RNG..phys::RNG + phys::RNG_SIZE).contains(&addr) {
            let mut x = self.rng_state;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.rng_state = x;
            let b = x.to_be_bytes();
            buf.copy_from_slice(&b[8 - n.min(8)..]);
            return Ok(());
        }
        if (phys::FUSES..phys::FUSES + phys::FUSES_SIZE).contains(&addr) {
            return if self.fuse_read(addr, buf) { Ok(()) } else { Err(fault) };
        }
        if addr >= phys::NAND && addr + (n as u64) <= phys::NAND + phys::NAND_WINDOW {
            let o = (addr - phys::NAND) as usize;
            // Past the end of the chip reads as erased flash.
            for (i, b) in buf.iter_mut().enumerate() {
                *b = self.nand.get(o + i).copied().unwrap_or(0xFF);
            }
            return Ok(());
        }
        self.mmio(addr, buf, false, &[])
    }

    fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), BusFault> {
        let n = data.len();
        if addr + n as u64 <= phys::RAM + phys::RAM_SIZE {
            self.ram[addr as usize..addr as usize + n].copy_from_slice(data);
            return Ok(());
        }
        if addr >= phys::SRAM && addr + n as u64 <= phys::SRAM + phys::SRAM_SIZE {
            let o = (addr - phys::SRAM) as usize;
            self.sram[o..o + n].copy_from_slice(data);
            return Ok(());
        }
        if addr == phys::POST && n == 8 {
            self.post.push(data[0]);
            return Ok(());
        }
        if (phys::NAND..phys::NAND + phys::NAND_WINDOW).contains(&addr) {
            // The mapped flash is read-only; writes go through the controller.
            return Err(BusFault { addr, size: n as u8, write: true });
        }
        self.mmio(addr, &mut [], true, data)
    }
}
