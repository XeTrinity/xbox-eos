//! The flash controller of consoles that keep their system on an eMMC chip
//! (Corona 4GB). It takes the place of the raw NAND controller, at the same
//! address and interrupt, and is an SD host controller with the standard's
//! registers: SDHCI 2.0 with ADMA2, 32-bit little-endian.
//!
//! The kernel looks for it at [`VERSION`], which is 0 on raw NAND, but only if
//! the host bridge has revision [`BRIDGE_REVISION`] or later.
//!
//! Model: commands complete instantly. The chip ends where the image does, so
//! the console finds its system and no room for the user's own files.

use crate::dma::Dma;
pub use crate::sfcx::{BASE, IRQ, SIZE};

pub const BLOCK: u64 = 0x04;
pub const ARGUMENT: u64 = 0x08;
pub const COMMAND: u64 = 0x0C;
pub const RESPONSE: u64 = 0x10;
/// Its bytes are in the chip's order.
pub const DATA: u64 = 0x20;
pub const PRESENT: u64 = 0x24;
pub const HOST_CONTROL: u64 = 0x28;
pub const CLOCK: u64 = 0x2C;
pub const STATUS: u64 = 0x30;
pub const STATUS_ENABLE: u64 = 0x34;
pub const SIGNAL_ENABLE: u64 = 0x38;
pub const DESCRIPTORS: u64 = 0x58;
/// Not in the standard; see [`vendor`].
pub const VENDOR: u64 = 0xF0;
pub const VERSION: u64 = 0xFC;

/// The first revision whose flash controller the kernel looks at.
pub const BRIDGE_REVISION: u8 = 0x70;

pub mod cmd {
    pub const GO_IDLE: u32 = 0;
    pub const SELECT: u32 = 7;
    pub const EXT_CSD: u32 = 8;
    pub const STOP: u32 = 12;
    pub const SEND_STATUS: u32 = 13;
    pub const SET_BLOCK_LEN: u32 = 16;
    pub const READ: u32 = 17;
    pub const READ_MULTIPLE: u32 = 18;
    pub const SET_BLOCK_COUNT: u32 = 23;
    pub const WRITE: u32 = 24;
    pub const WRITE_MULTIPLE: u32 = 25;

    /// Low half of the command register: how data moves.
    pub const DMA: u32 = 0x1;
    pub const COUNT: u32 = 0x2;
    /// In the high half.
    pub const BUSY: u32 = 0x3_0000;
    pub const HAS_DATA: u32 = 0x20_0000;
}

pub mod status {
    pub const COMMAND_DONE: u32 = 0x1;
    pub const TRANSFER_DONE: u32 = 0x2;
    pub const WRITE_READY: u32 = 0x10;
    pub const READ_READY: u32 = 0x20;
    pub const ERROR: u32 = 0x8000;
    pub const COMMAND_TIMEOUT: u32 = 0x1_0000;
    pub const DATA_TIMEOUT: u32 = 0x10_0000;
    pub const ADMA: u32 = 0x200_0000;
}

/// What the kernel's and libxenon's drivers do with the register, and all that
/// is known of it.
pub mod vendor {
    /// Commands give addresses in bytes, not in blocks.
    pub const BYTES: u32 = 0x10;
    /// Addresses in blocks are possible.
    pub const BLOCKS: u32 = 0x20;
    pub const RESET_DONE: u32 = 0x20_0000;
}

const CLOCK_ON: u32 = 0x1;
const CLOCK_STABLE: u32 = 0x2;
const RESET_ALL: u32 = 0x100_0000;
const RESET_LINES: u32 = 0x600_0000;
const BLOCK_SIZE: usize = 0x200;
/// Card state "transfer", ready for data.
const CARD_READY: u32 = 0x900;
const OUT_OF_RANGE: u32 = 0x8000_0000;

#[derive(Debug, Clone)]
pub struct Emmc {
    block: u32,
    argument: u32,
    command: u32,
    response: [u32; 4],
    host_control: u32,
    clock: u32,
    status: u32,
    status_enable: u32,
    signal_enable: u32,
    descriptors: u32,
    vendor: u32,
    /// From SET_BLOCK_COUNT, for the next command.
    blocks: u32,
    /// What goes through the data register, how far it is, and where on the
    /// chip it goes if it is a write.
    buffer: Vec<u8>,
    at: usize,
    target: Option<usize>,
    pub irq_request: bool,
    pub commands: u64,
    pub read_bytes: u64,
    pub written_bytes: u64,
    /// Where on the chip a transfer has just put something, until it is taken.
    pub wrote: std::ops::Range<usize>,
    /// Commands that failed: (command, argument).
    pub failed: Vec<(u32, u32)>,
}

impl Default for Emmc {
    fn default() -> Self {
        Emmc {
            block: 0,
            argument: 0,
            command: 0,
            response: [0; 4],
            host_control: 0,
            clock: 0,
            status: 0,
            // The kernel waits for interrupts without ever enabling them here.
            status_enable: !0,
            signal_enable: !0,
            descriptors: 0,
            vendor: vendor::BYTES | vendor::BLOCKS | vendor::RESET_DONE,
            blocks: 0,
            buffer: Vec::new(),
            at: 0,
            target: None,
            irq_request: false,
            commands: 0,
            read_bytes: 0,
            written_bytes: 0,
            wrote: 0..0,
            failed: Vec::new(),
        }
    }
}

impl Emmc {
    pub fn read(&mut self, offset: u64) -> u32 {
        match offset {
            BLOCK => self.block,
            ARGUMENT => self.argument,
            COMMAND => self.command,
            RESPONSE..DATA => self.response[(offset - RESPONSE) as usize / 4],
            DATA => self.take(),
            // Card present and writable, its lines idle.
            PRESENT => 0x01FF_0000,
            HOST_CONTROL => self.host_control,
            CLOCK => self.clock,
            STATUS => self.status,
            STATUS_ENABLE => self.status_enable,
            SIGNAL_ENABLE => self.signal_enable,
            DESCRIPTORS => self.descriptors,
            VENDOR => self.vendor,
            VERSION => 0x0001_0000,
            _ => 0,
        }
    }

    /// Write a register. Commands run on `chip` and may DMA from or to `ram`.
    pub fn write(&mut self, offset: u64, v: u32, chip: &mut [u8], ram: &mut dyn Dma) {
        match offset {
            BLOCK => self.block = v,
            ARGUMENT => self.argument = v,
            COMMAND => {
                self.command = v;
                self.run(chip, ram);
            }
            DATA => self.put(v, chip),
            HOST_CONTROL => self.host_control = v,
            CLOCK => self.set_clock(v),
            STATUS => self.status &= !v,
            STATUS_ENABLE => self.status_enable = v,
            SIGNAL_ENABLE => self.signal_enable = v,
            DESCRIPTORS => self.descriptors = v,
            VENDOR => self.vendor = v & !vendor::RESET_DONE | self.vendor & vendor::RESET_DONE,
            _ => {}
        }
    }

    fn set_clock(&mut self, v: u32) {
        if v & RESET_ALL != 0 {
            *self = Emmc {
                commands: self.commands,
                read_bytes: self.read_bytes,
                written_bytes: self.written_bytes,
                failed: std::mem::take(&mut self.failed),
                ..Default::default()
            };
            return;
        }
        if v & RESET_LINES != 0 {
            self.end_transfer();
        }
        self.clock = v & !(RESET_LINES | CLOCK_STABLE);
        if v & CLOCK_ON != 0 {
            self.clock |= CLOCK_STABLE;
        }
    }

    fn end_transfer(&mut self) {
        self.buffer.clear();
        self.at = 0;
        self.target = None;
    }

    fn raise(&mut self, bits: u32) {
        let bits = bits & self.status_enable;
        self.status |= bits;
        self.irq_request |= bits & self.signal_enable != 0;
    }

    fn fail(&mut self, bits: u32) {
        if self.failed.len() < 64 {
            self.failed.push((self.command >> 24 & 0x3F, self.argument));
        }
        self.end_transfer();
        self.raise(status::ERROR | bits);
    }

    fn run(&mut self, chip: &mut [u8], ram: &mut dyn Dma) {
        self.commands += 1;
        self.end_transfer();
        let blocks = std::mem::take(&mut self.blocks);
        let index = self.command >> 24 & 0x3F;
        self.response = [CARD_READY, 0, 0, 0];
        let known = match index {
            cmd::GO_IDLE | cmd::SELECT | cmd::STOP | cmd::SEND_STATUS | cmd::SET_BLOCK_LEN => true,
            cmd::SET_BLOCK_COUNT => {
                self.blocks = self.argument & 0xFFFF;
                true
            }
            cmd::EXT_CSD | cmd::READ | cmd::READ_MULTIPLE | cmd::WRITE | cmd::WRITE_MULTIPLE => self.command & cmd::HAS_DATA != 0,
            _ => false,
        };
        if !known {
            return self.fail(status::COMMAND_TIMEOUT);
        }
        if self.command & cmd::HAS_DATA == 0 {
            let busy = self.command & cmd::BUSY == cmd::BUSY;
            return self.raise(status::COMMAND_DONE | if busy { status::TRANSFER_DONE } else { 0 });
        }
        let multiple = matches!(index, cmd::READ_MULTIPLE | cmd::WRITE_MULTIPLE);
        let len = BLOCK_SIZE
            * match multiple {
                true if self.command & cmd::COUNT != 0 => self.block >> 16,
                true => blocks,
                false => 1,
            } as usize;
        let write = matches!(index, cmd::WRITE | cmd::WRITE_MULTIPLE);
        let from = if self.vendor & vendor::BYTES != 0 { self.argument as usize } else { self.argument as usize * BLOCK_SIZE };
        let data = match index {
            cmd::EXT_CSD => ext_csd(chip.len()),
            _ => match chip.get(from..from + len) {
                Some(d) => d.to_vec(),
                None => {
                    self.response[0] |= OUT_OF_RANGE;
                    return self.fail(status::COMMAND_DONE | status::DATA_TIMEOUT);
                }
            },
        };
        self.raise(status::COMMAND_DONE);
        if self.command & cmd::DMA != 0 {
            let card = if write { Err(&mut chip[from..from + len]) } else { Ok(&data[..]) };
            if self.dma(card, len, ram) {
                self.count(write.then_some(from), len);
                self.raise(status::TRANSFER_DONE);
            } else {
                self.fail(status::ADMA);
            }
            return;
        }
        self.target = write.then_some(from);
        self.buffer = data;
        self.raise(if write { status::WRITE_READY } else { status::READ_READY });
    }

    fn count(&mut self, written_to: Option<usize>, len: usize) {
        let Some(at) = written_to else { return self.read_bytes += len as u64 };
        self.written_bytes += len as u64;
        self.wrote = at..at + len;
    }

    /// Follow the descriptors, from the card (`Ok`) or to it (`Err`).
    fn dma(&self, mut card: Result<&[u8], &mut [u8]>, len: usize, ram: &mut dyn Dma) -> bool {
        const VALID: u32 = 0x1;
        const END: u32 = 0x2;
        let mut table = self.descriptors as usize & 0x1FFF_FFFF;
        let mut done = 0;
        for _ in 0..0x1000 {
            let Some(d) = ram.get(table..table + 8) else { return false };
            let word = |i: usize| u32::from_le_bytes(d[i..i + 4].try_into().unwrap());
            let (what, addr) = (word(0), word(4) as usize & 0x1FFF_FFFF);
            table += 8;
            if what & VALID == 0 {
                return false;
            }
            match what >> 4 & 3 {
                2 => {
                    let n = match what >> 16 {
                        0 => 0x1_0000,
                        n => n as usize,
                    }
                    .min(len - done);
                    match &mut card {
                        Ok(from) => match ram.get_mut(addr..addr + n) {
                            Some(to) => to.copy_from_slice(&from[done..done + n]),
                            None => return false,
                        },
                        Err(to) => match ram.get(addr..addr + n) {
                            Some(from) => to[done..done + n].copy_from_slice(from),
                            None => return false,
                        },
                    }
                    done += n;
                }
                3 => table = addr,
                _ => {}
            }
            if done == len {
                return true;
            }
            if what & END != 0 {
                return false;
            }
        }
        false
    }

    fn take(&mut self) -> u32 {
        let Some(b) = self.buffer.get(self.at..self.at + 4).filter(|_| self.target.is_none()) else { return 0 };
        let v = u32::from_le_bytes(b.try_into().unwrap());
        self.advance(status::READ_READY);
        v
    }

    fn put(&mut self, v: u32, chip: &mut [u8]) {
        let Some(to) = self.target else { return };
        let to = to + self.at;
        chip[to..to + 4].copy_from_slice(&v.to_le_bytes());
        self.advance(status::WRITE_READY);
    }

    fn advance(&mut self, ready: u32) {
        self.at += 4;
        if self.at == self.buffer.len() {
            self.count(self.target, self.at);
            self.end_transfer();
            self.raise(status::TRANSFER_DONE);
        } else if self.at.is_multiple_of(BLOCK_SIZE) {
            self.raise(ready);
        }
    }
}

/// What the chip says about itself: only its size and the version of the
/// layout are filled in.
fn ext_csd(size: usize) -> Vec<u8> {
    let mut d = vec![0; BLOCK_SIZE];
    d[192] = 5;
    d[212..216].copy_from_slice(&((size / BLOCK_SIZE) as u32).to_le_bytes());
    d
}

xe_state::state!(Emmc {
    block,
    argument,
    command,
    response,
    host_control,
    clock,
    status,
    status_enable,
    signal_enable,
    descriptors,
    vendor,
    blocks,
    buffer,
    at,
    target,
    irq_request,
    commands,
    read_bytes,
    written_bytes,
    failed,
} skip { wrote });

#[cfg(test)]
mod tests {
    use super::*;

    const R: u32 = 0x3A_0000;

    fn chip() -> Vec<u8> {
        (0..BLOCK_SIZE * 16).map(|i| (i / BLOCK_SIZE * 16 + i % 13) as u8).collect()
    }

    fn go(e: &mut Emmc, command: u32, flags: u32, argument: u32, chip: &mut [u8], ram: &mut Vec<u8>) -> u32 {
        e.write(STATUS, !0, chip, ram);
        e.irq_request = false;
        e.write(ARGUMENT, argument, chip, ram);
        e.write(COMMAND, command << 24 | flags, chip, ram);
        assert!(e.irq_request);
        e.read(STATUS)
    }

    fn describe(ram: &mut [u8], at: usize, list: &[(u32, u32)]) {
        for (i, (what, addr)) in list.iter().enumerate() {
            ram[at + 8 * i..][..4].copy_from_slice(&what.to_le_bytes());
            ram[at + 8 * i + 4..][..4].copy_from_slice(&addr.to_le_bytes());
        }
    }

    #[test]
    fn size_comes_through_the_data_register() {
        let (mut chip, mut ram) = (chip(), vec![0u8; 0x100]);
        let mut e = Emmc::default();
        assert_ne!(e.read(VERSION), 0);
        assert_eq!(go(&mut e, cmd::EXT_CSD, R | 0x10, 0, &mut chip, &mut ram), status::COMMAND_DONE | status::READ_READY);
        let csd: Vec<u8> = (0..BLOCK_SIZE / 4).flat_map(|_| e.read(DATA).to_le_bytes()).collect();
        assert_eq!(csd[212..216], 16u32.to_le_bytes());
        assert_ne!(e.read(STATUS) & status::TRANSFER_DONE, 0);
    }

    #[test]
    fn dma_follows_the_descriptors_both_ways() {
        let (mut chip, mut ram) = (chip(), vec![0u8; 0x4000]);
        let before = chip.clone();
        let mut e = Emmc::default();
        e.write(VENDOR, 0, &mut chip, &mut ram);
        describe(&mut ram, 0, &[(0x100 << 16 | 0x21, 0x1000), (0x300 << 16 | 0x23, 0x2000)]);
        go(&mut e, cmd::SET_BLOCK_COUNT, 0x1A_0000, 2, &mut chip, &mut ram);
        e.write(BLOCK, 2 << 16 | 0x200, &mut chip, &mut ram);
        let done = status::COMMAND_DONE | status::TRANSFER_DONE;
        assert_eq!(go(&mut e, cmd::READ_MULTIPLE, R | 0x33, 3, &mut chip, &mut ram), done);
        assert_eq!(ram[0x1000..0x1100], before[0x600..0x700]);
        assert_eq!(ram[0x2000..0x2300], before[0x700..0xA00]);

        ram[0x1000..0x1100].fill(0xEE);
        assert_eq!(go(&mut e, cmd::WRITE_MULTIPLE, R | 0x23, 8, &mut chip, &mut ram), done);
        assert_eq!(e.wrote, 0x1000..0x1400);
        assert_eq!(chip[0x1000..0x1100], [0xEE; 0x100]);
        assert_eq!(chip[0x1100..0x1400], before[0x700..0xA00]);
        assert_eq!((&chip[..0x1000], &chip[0x1400..]), (&before[..0x1000], &before[0x1400..]));
    }

    #[test]
    fn addresses_are_bytes_until_the_driver_asks_for_blocks() {
        let (mut chip, mut ram) = (chip(), vec![0u8; 0x100]);
        let mut e = Emmc::default();
        go(&mut e, cmd::READ, R | 0x10, 0x400, &mut chip, &mut ram);
        assert_eq!(e.read(DATA).to_le_bytes(), chip[0x400..0x404]);
        e.write(VENDOR, vendor::BLOCKS, &mut chip, &mut ram);
        go(&mut e, cmd::READ, R | 0x10, 4, &mut chip, &mut ram);
        assert_eq!(e.read(DATA).to_le_bytes(), chip[0x800..0x804]);
        e.write(CLOCK, RESET_ALL, &mut chip, &mut ram);
        assert_eq!(e.read(CLOCK), 0);
        assert_eq!(e.read(VENDOR), vendor::BYTES | vendor::BLOCKS | vendor::RESET_DONE);
    }

    #[test]
    fn what_cannot_be_done_is_an_error() {
        let (mut chip, mut ram) = (chip(), vec![0u8; 0x100]);
        let mut e = Emmc::default();
        assert_ne!(go(&mut e, cmd::READ, R | 0x10, 16 * 0x200, &mut chip, &mut ram) & status::ERROR, 0, "past the end");
        assert_ne!(go(&mut e, cmd::READ, R | 0x11, 0, &mut chip, &mut ram) & status::ADMA, 0, "no descriptor");
        assert_ne!(go(&mut e, 55, 0x1A_0000, 0, &mut chip, &mut ram) & status::COMMAND_TIMEOUT, 0);
        assert_eq!(e.failed, [(17, 0x2000), (17, 0), (55, 0)]);
    }
}
