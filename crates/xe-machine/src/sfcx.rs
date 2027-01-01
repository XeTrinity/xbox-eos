//! The NAND flash controller (SFCX) at 0xEA00_C000.
//!
//! Register layout and commands follow libxenon's driver. Registers are
//! 32-bit little-endian, except the data register, whose bytes come out
//! in flash order.
//!
//! Model: commands complete instantly. Logical addresses map straight onto
//! the spare-stripped image (no bad-block remapping: a dump with remapped
//! blocks would need the block ids in the spare area honoured). Physical
//! reads return the page plus its 16 spare bytes.

use std::collections::BTreeSet;

use crate::dma::Dma;

pub const BASE: u64 = 0x200_EA00_C000;
pub const SIZE: u64 = 0x100;

pub const CONFIG: u64 = 0x00;
pub const STATUS: u64 = 0x04;
pub const COMMAND: u64 = 0x08;
pub const ADDRESS: u64 = 0x0C;
pub const DATA: u64 = 0x10;
pub const LOGICAL: u64 = 0x14;
pub const PHYSICAL: u64 = 0x18;
pub const DPHYSADDR: u64 = 0x1C;
pub const MPHYSADDR: u64 = 0x20;
pub const PHISON: u64 = 0xFC;

pub mod cmd {
    pub const PAGE_BUF_TO_REG: u32 = 0x00;
    pub const REG_TO_PAGE_BUF: u32 = 0x01;
    pub const LOG_PAGE_TO_BUF: u32 = 0x02;
    pub const PHY_PAGE_TO_BUF: u32 = 0x03;
    pub const WRITE_PAGE_TO_PHY: u32 = 0x04;
    pub const BLOCK_ERASE: u32 = 0x05;
    pub const DMA_LOG_TO_RAM: u32 = 0x06;
    pub const DMA_PHY_TO_RAM: u32 = 0x07;
    pub const DMA_RAM_TO_PHY: u32 = 0x08;
    pub const UNLOCK_0: u32 = 0x55;
    pub const UNLOCK_1: u32 = 0xAA;
}

pub const CONFIG_INT_EN: u32 = 0x4;
pub const CONFIG_WP_EN: u32 = 0x8;
pub const CONFIG_DMA_LEN: u32 = 0x3C0;
pub const STATUS_ILL_LOG: u32 = 0x800;
pub const STATUS_PIN_WP_N: u32 = 0x400;
pub const STATUS_PIN_BY_N: u32 = 0x200;
pub const STATUS_INT_CP: u32 = 0x100;
pub const STATUS_ADDR_ER: u32 = 0x80;
pub const STATUS_BUSY: u32 = 0x1;

/// The bridge interrupt the controller raises (from the Linux port's table).
pub const IRQ: u64 = 13;

pub const PAGE: usize = 0x200;
pub const SPARE: usize = 0x10;
/// Pages in a block, which can only be erased as a whole.
const PAGES: usize = 0x20;

/// Geometry bits of CONFIG for a 16 MB small-block part on the newer
/// controller (libxenon: bits 17..18 = 1, bits 4..5 = 1, meta type 1).
pub const CONFIG_16MB_SMALL_BLOCK: u32 = (1 << 17) | (1 << 4);

#[derive(Debug, Clone)]
pub struct Sfcx {
    pub config: u32,
    pub status: u32,
    pub address: u32,
    pub logical: u32,
    pub physical: u32,
    pub dphys: u32,
    pub mphys: u32,
    pub data: u32,
    /// The controller's page buffer (data + spare).
    pub buf: [u8; PAGE + SPARE],
    /// Commands executed, for logs: (command, address).
    pub log: Vec<(u32, u32)>,
    pub commands: u64,
    /// Bytes moved into RAM by DMA.
    pub dma_bytes: u64,
    /// Set when the controller wants to interrupt the CPU.
    pub irq_request: bool,
}

impl Default for Sfcx {
    fn default() -> Self {
        Sfcx {
            config: CONFIG_16MB_SMALL_BLOCK,
            status: STATUS_PIN_BY_N | STATUS_PIN_WP_N,
            address: 0,
            logical: 0,
            physical: 0,
            dphys: 0,
            mphys: 0,
            data: 0,
            buf: [0xFF; PAGE + SPARE],
            log: Vec::new(),
            commands: 0,
            dma_bytes: 0,
            irq_request: false,
        }
    }
}

/// What the flash holds: logical bytes and per-page spare.
pub struct Flash<'a> {
    pub data: &'a mut [u8],
    pub spare: &'a mut [[u8; SPARE]],
    /// Every page written or erased is added.
    pub changed: &'a mut BTreeSet<u32>,
}

impl Flash<'_> {
    fn page(&self, page: usize, out: &mut [u8; PAGE + SPARE]) -> bool {
        let off = page * PAGE;
        if off + PAGE > self.data.len() {
            out.fill(0xFF);
            return false;
        }
        out[..PAGE].copy_from_slice(&self.data[off..off + PAGE]);
        match self.spare.get(page) {
            Some(s) => out[PAGE..].copy_from_slice(s),
            None => out[PAGE..].fill(0xFF),
        }
        true
    }

    /// Writing can only clear bits.
    fn program(&mut self, page: usize, data: &[u8], spare: &[u8]) -> bool {
        let off = page * PAGE;
        let Some(old) = self.data.get_mut(off..off + PAGE) else { return false };
        old.iter_mut().zip(data).for_each(|(o, n)| *o &= n);
        if let Some(old) = self.spare.get_mut(page) {
            old.iter_mut().zip(spare).for_each(|(o, n)| *o &= n);
        }
        self.changed.insert(page as u32);
        true
    }

    /// Erasing the block a page is in sets them all.
    fn erase(&mut self, page: usize) -> bool {
        let first = page - page % PAGES;
        let Some(data) = self.data.get_mut(first * PAGE..(first + PAGES) * PAGE) else { return false };
        data.fill(0xFF);
        if let Some(spare) = self.spare.get_mut(first..first + PAGES) {
            spare.fill([0xFF; SPARE]);
        }
        self.changed.extend(first as u32..(first + PAGES) as u32);
        true
    }
}

impl Sfcx {
    pub fn handles(addr: u64) -> bool {
        (BASE..BASE + SIZE).contains(&addr)
    }

    pub fn read(&mut self, addr: u64) -> u32 {
        match addr - BASE {
            CONFIG => self.config,
            STATUS => self.status,
            ADDRESS => self.address,
            DATA => self.data,
            LOGICAL => self.logical,
            PHYSICAL => self.physical,
            DPHYSADDR => self.dphys,
            MPHYSADDR => self.mphys,
            _ => 0,
        }
    }

    /// Write a register. Commands run against `flash` and may DMA into
    /// `ram`.
    pub fn write(&mut self, addr: u64, v: u32, flash: &mut Flash, ram: &mut dyn Dma) {
        match addr - BASE {
            CONFIG => self.config = (v & !0x0006_0030) | (self.config & 0x0006_0030),
            // Writing a status bit clears it (drivers write back what
            // they read).
            STATUS => self.status &= !(v & !(STATUS_PIN_BY_N | STATUS_PIN_WP_N)),
            ADDRESS => self.address = v,
            DATA => self.data = v,
            LOGICAL => self.logical = v,
            PHYSICAL => self.physical = v,
            DPHYSADDR => self.dphys = v,
            MPHYSADDR => self.mphys = v,
            COMMAND => self.command(v, flash, ram),
            _ => {}
        }
    }

    fn dma_pages(&self) -> usize {
        (((self.config & CONFIG_DMA_LEN) >> 6) + 1) as usize
    }

    fn command(&mut self, c: u32, flash: &mut Flash, ram: &mut dyn Dma) {
        self.commands += 1;
        if self.log.len() < 4096 && c != cmd::PAGE_BUF_TO_REG && c != cmd::REG_TO_PAGE_BUF {
            self.log.push((c, self.address));
        }
        let page = (self.address as usize) / PAGE;
        match c {
            cmd::PAGE_BUF_TO_REG => {
                let o = (self.address as usize) % (PAGE + SPARE);
                let mut b = [0u8; 4];
                for (i, x) in b.iter_mut().enumerate() {
                    *x = self.buf.get(o + i).copied().unwrap_or(0xFF);
                }
                // The data register reads back in flash byte order; the
                // register file is little-endian, so store it that way.
                self.data = u32::from_le_bytes(b);
                self.address = self.address.wrapping_add(4);
                return;
            }
            cmd::REG_TO_PAGE_BUF => {
                let o = (self.address as usize) % (PAGE + SPARE);
                let b = self.data.to_le_bytes();
                for (i, x) in b.iter().enumerate() {
                    if let Some(d) = self.buf.get_mut(o + i) {
                        *d = *x;
                    }
                }
                self.address = self.address.wrapping_add(4);
                return;
            }
            cmd::LOG_PAGE_TO_BUF | cmd::PHY_PAGE_TO_BUF => {
                let mut b = [0u8; PAGE + SPARE];
                if !flash.page(page, &mut b) {
                    self.status |= STATUS_ADDR_ER;
                }
                self.buf = b;
                self.logical = self.address;
                self.physical = self.address;
            }
            cmd::DMA_LOG_TO_RAM | cmd::DMA_PHY_TO_RAM => {
                for i in 0..self.dma_pages() {
                    let mut b = [0u8; PAGE + SPARE];
                    if !flash.page(page + i, &mut b) {
                        self.status |= STATUS_ADDR_ER;
                    }
                    let d = (self.dphys as usize & 0x1FFF_FFFF) + i * PAGE;
                    if let Some(dst) = ram.get_mut(d..d + PAGE) {
                        dst.copy_from_slice(&b[..PAGE]);
                        self.dma_bytes += PAGE as u64;
                    }
                    let m = (self.mphys as usize & 0x1FFF_FFFF) + i * SPARE;
                    if let Some(dst) = ram.get_mut(m..m + SPARE) {
                        dst.copy_from_slice(&b[PAGE..]);
                    }
                }
            }
            cmd::WRITE_PAGE_TO_PHY => {
                if !flash.program(page, &self.buf[..PAGE], &self.buf[PAGE..]) {
                    self.status |= STATUS_ADDR_ER;
                }
            }
            cmd::DMA_RAM_TO_PHY => {
                for i in 0..self.dma_pages() {
                    let d = (self.dphys as usize & 0x1FFF_FFFF) + i * PAGE;
                    let m = (self.mphys as usize & 0x1FFF_FFFF) + i * SPARE;
                    let mut b = [0xFF; PAGE + SPARE];
                    if let Some(src) = ram.get(d..d + PAGE) {
                        b[..PAGE].copy_from_slice(src);
                    }
                    if let Some(src) = ram.get(m..m + SPARE) {
                        b[PAGE..].copy_from_slice(src);
                    }
                    if !flash.program(page + i, &b[..PAGE], &b[PAGE..]) {
                        self.status |= STATUS_ADDR_ER;
                    }
                }
            }
            cmd::BLOCK_ERASE => {
                let erased = flash.erase(page);
                if !erased {
                    self.status |= STATUS_ADDR_ER;
                }
            }
            // The unlock sequence before a write or an erase, too.
            _ => {}
        }
        self.status |= STATUS_PIN_BY_N;
        if self.config & CONFIG_INT_EN != 0 {
            self.status |= STATUS_INT_CP;
            self.irq_request = true;
        }
    }
}

xe_state::state!(Sfcx { config, status, address, logical, physical, dphys, mphys, data, buf, log, commands, dma_bytes, irq_request });

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logical_read_through_data_register() {
        let mut data = vec![0u8; PAGE * 4];
        data[PAGE..PAGE + 4].copy_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF]);
        let mut spare = vec![[0x11u8; SPARE]; 4];
        let mut flash = Flash { data: &mut data, spare: &mut spare, changed: &mut BTreeSet::new() };
        let mut ram = vec![0u8; 0x10000];
        let mut s = Sfcx::default();
        s.write(BASE + ADDRESS, PAGE as u32, &mut flash, &mut ram);
        s.write(BASE + COMMAND, cmd::LOG_PAGE_TO_BUF, &mut flash, &mut ram);
        assert_eq!(s.read(BASE + STATUS) & STATUS_BUSY, 0);
        s.write(BASE + ADDRESS, 0, &mut flash, &mut ram);
        s.write(BASE + COMMAND, cmd::PAGE_BUF_TO_REG, &mut flash, &mut ram);
        assert_eq!(s.read(BASE + DATA).to_le_bytes(), [0xDE, 0xAD, 0xBE, 0xEF]);
        // DMA two pages with their spare.
        s.write(BASE + CONFIG, 1 << 6, &mut flash, &mut ram);
        s.write(BASE + ADDRESS, PAGE as u32, &mut flash, &mut ram);
        s.write(BASE + DPHYSADDR, 0x1000, &mut flash, &mut ram);
        s.write(BASE + MPHYSADDR, 0x3000, &mut flash, &mut ram);
        s.write(BASE + COMMAND, cmd::DMA_PHY_TO_RAM, &mut flash, &mut ram);
        assert_eq!(&ram[0x1000..0x1004], &[0xDE, 0xAD, 0xBE, 0xEF]);
        assert_eq!(ram[0x3000], 0x11);
        assert_eq!(ram[0x3010], 0x11);
        assert_eq!(s.read(BASE + CONFIG) & 0x0006_0030, CONFIG_16MB_SMALL_BLOCK, "geometry is read-only");
    }

    #[test]
    fn a_block_can_be_erased_and_written_anew() {
        let mut data = vec![0x0F; 3 * PAGES * PAGE];
        let mut spare = vec![[0x22; SPARE]; 3 * PAGES];
        let mut changed = BTreeSet::new();
        let mut ram = vec![0u8; 0x4000];
        ram[0x1000..0x1000 + 2 * PAGE].fill(0x3C);
        ram[0x3000..0x3000 + 2 * SPARE].fill(0x77);
        let mut s = Sfcx::default();
        let mut go = |s: &mut Sfcx, command: u32, page: usize| {
            let mut flash = Flash { data: &mut data, spare: &mut spare, changed: &mut changed };
            for (register, v) in [
                (CONFIG, 1 << 6),
                (DPHYSADDR, 0x1000),
                (MPHYSADDR, 0x3000),
                (ADDRESS, (page * PAGE) as u32),
                (COMMAND, cmd::UNLOCK_0),
                (COMMAND, cmd::UNLOCK_1),
                (COMMAND, command),
            ] {
                s.write(BASE + register, v, &mut flash, &mut ram);
            }
        };
        go(&mut s, cmd::DMA_RAM_TO_PHY, 1);
        go(&mut s, cmd::BLOCK_ERASE, PAGES + 5);
        go(&mut s, cmd::DMA_RAM_TO_PHY, PAGES + 1);
        assert_eq!(s.read(BASE + STATUS) & STATUS_ADDR_ER, 0);
        go(&mut s, cmd::BLOCK_ERASE, 3 * PAGES);
        assert_ne!(s.read(BASE + STATUS) & STATUS_ADDR_ER, 0, "there is no such block");
        let seen = [0, 1, 2, 3, PAGES, PAGES + 1, PAGES + 2, PAGES + 3, 2 * PAGES].map(|p| (data[p * PAGE], spare[p][0]));
        let (old, over, erased, new) = ((0x0F, 0x22), (0x0C, 0x22), (0xFF, 0xFF), (0x3C, 0x77));
        assert_eq!(seen, [old, over, over, old, erased, new, new, erased, old]);
        assert!(changed.into_iter().eq([1, 2].into_iter().chain(PAGES as u32..2 * PAGES as u32)));
    }
}
