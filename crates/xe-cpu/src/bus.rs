//! The CPU's view of physical memory and devices.
//!
//! All accesses are big-endian, as on the real machine. The CPU only ever
//! hands the bus *physical* addresses (after HRMOR / translation).

/// A physical access that nothing answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BusFault {
    pub addr: u64,
    pub size: u8,
    pub write: bool,
}

impl std::fmt::Display for BusFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} of {} bytes at physical {:#018x}", if self.write { "write" } else { "read" }, self.size, self.addr)
    }
}

pub trait Bus {
    /// Read `buf.len()` bytes (1, 2, 4, 8 or 16; or a cache line) at `addr`.
    fn read(&mut self, addr: u64, buf: &mut [u8]) -> Result<(), BusFault>;
    /// Write `data` at `addr`.
    fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), BusFault>;

    /// The host address of the 4 KB page of plain memory at `addr`, for
    /// recompiled code to use directly, and whether it may write there too,
    /// which it may if it asked to. None sends every access to `read` and
    /// `write`. The pointer goes into this slot of [`Thread::fast`].
    ///
    /// [`Thread::fast`]: crate::Thread::fast
    fn ram_page(&mut self, _addr: u64, _write: bool, _slot: usize) -> Option<(*mut u8, bool)> {
        None
    }
    /// Where in RAM code fetched from `addr` lives, if it does.
    fn code_addr(&self, _addr: u64) -> Option<u32> {
        None
    }
    /// The CPU may be about to fetch new code from the cache line at
    /// `addr` (icbi).
    fn code_changed(&mut self, _addr: u64) {}
    /// Start watching the cache line at `addr` for [`Bus::store_reserved`].
    /// Buses that only one thread uses at a time need not do anything.
    fn reserve(&mut self, _addr: u64) -> u64 {
        0
    }
    /// The store of a stwcx. or stdcx. False if another thread has changed
    /// the line since `mark` came from `reserve`, when `old` was there.
    fn store_reserved(&mut self, addr: u64, data: &[u8], _old: u64, _mark: u64) -> Result<bool, BusFault> {
        self.write(addr, data).map(|()| true)
    }
    /// Something happened that the machine must look at before the thread
    /// goes on.
    fn attention(&self) -> bool {
        false
    }
    /// Ticks since the last call, where time passes while a thread runs. The
    /// threads tell each other what time it is, so one that reads its clock
    /// must not be behind.
    fn passed(&mut self) -> u64 {
        0
    }

    fn read_u8(&mut self, addr: u64) -> Result<u8, BusFault> {
        let mut b = [0u8; 1];
        self.read(addr, &mut b)?;
        Ok(b[0])
    }
    fn read_u16(&mut self, addr: u64) -> Result<u16, BusFault> {
        let mut b = [0u8; 2];
        self.read(addr, &mut b)?;
        Ok(u16::from_be_bytes(b))
    }
    fn read_u32(&mut self, addr: u64) -> Result<u32, BusFault> {
        let mut b = [0u8; 4];
        self.read(addr, &mut b)?;
        Ok(u32::from_be_bytes(b))
    }
    fn read_u64(&mut self, addr: u64) -> Result<u64, BusFault> {
        let mut b = [0u8; 8];
        self.read(addr, &mut b)?;
        Ok(u64::from_be_bytes(b))
    }
    fn write_u8(&mut self, addr: u64, v: u8) -> Result<(), BusFault> {
        self.write(addr, &[v])
    }
    fn write_u16(&mut self, addr: u64, v: u16) -> Result<(), BusFault> {
        self.write(addr, &v.to_be_bytes())
    }
    fn write_u32(&mut self, addr: u64, v: u32) -> Result<(), BusFault> {
        self.write(addr, &v.to_be_bytes())
    }
    fn write_u64(&mut self, addr: u64, v: u64) -> Result<(), BusFault> {
        self.write(addr, &v.to_be_bytes())
    }
}

/// A flat block of RAM at `base`. Used by tests and simple harnesses.
pub struct FlatRam {
    pub base: u64,
    pub mem: Vec<u8>,
}

impl FlatRam {
    pub fn new(base: u64, size: usize) -> Self {
        Self { base, mem: vec![0; size] }
    }

    fn range(&self, addr: u64, len: usize, write: bool) -> Result<std::ops::Range<usize>, BusFault> {
        let fault = BusFault { addr, size: len as u8, write };
        let off = addr.checked_sub(self.base).ok_or(fault)? as usize;
        let end = off.checked_add(len).ok_or(fault)?;
        if end > self.mem.len() {
            return Err(fault);
        }
        Ok(off..end)
    }

    /// Copy big-endian instruction words in at `addr`.
    pub fn load_words(&mut self, addr: u64, words: &[u32]) {
        for (i, w) in words.iter().enumerate() {
            self.write_u32(addr + 4 * i as u64, *w).expect("load_words out of range");
        }
    }
}

impl Bus for FlatRam {
    fn read(&mut self, addr: u64, buf: &mut [u8]) -> Result<(), BusFault> {
        let r = self.range(addr, buf.len(), false)?;
        buf.copy_from_slice(&self.mem[r]);
        Ok(())
    }
    fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), BusFault> {
        let r = self.range(addr, data.len(), true)?;
        self.mem[r].copy_from_slice(data);
        Ok(())
    }
    fn ram_page(&mut self, addr: u64, write: bool, _slot: usize) -> Option<(*mut u8, bool)> {
        let r = self.range(addr & !0xFFF, 0x1000, write).ok()?;
        Some((self.mem[r].as_mut_ptr(), true))
    }
    fn code_addr(&self, addr: u64) -> Option<u32> {
        self.range(addr & !0xFFF, 0x1000, false).ok().map(|r| r.start as u32 + (addr & 0xFFF) as u32)
    }
}
