//! The physical address map of the Xenon SoC as the boot chain sees it.
//!
//! Addresses here are physical (what the CPU puts on the bus after HRMOR /
//! translation, with the top four bits of the effective address dropped).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use xe_cpu::{Bus, BusFault};

use crate::disk_image::DiskImage;
use crate::dma::Shared;

/// Physical address regions.
pub mod phys {
    /// Main memory, 512 MB.
    pub const RAM: u64 = 0;
    pub const RAM_SIZE: u64 = 512 << 20;
    /// RAM is mirrored from RAM_SIZE up to here.
    pub const RAM_MIRROR_END: u64 = 0x8000_0000;
    /// CPU boot ROM (1BL). Not available: the boot harness stands in for it.
    pub const ROM: u64 = 0x200_0000_0000;
    pub const ROM_SIZE: u64 = 0x8000;
    /// On-die SRAM the early bootloaders run in.
    pub const SRAM: u64 = 0x200_0001_0000;
    pub const SRAM_SIZE: u64 = 0x1_0000;
    /// SRAM as seen by code fetched at EA 0x0200_xxxx with HRMOR =
    /// 0x200_0000_0000 (the boot ROM's handoff). Assumed alias: it is the
    /// only mapping consistent with CB_A's computed jump to 0x0200_03E0.
    pub const SRAM_ALIAS: u64 = 0x200_0200_0000;
    /// eFuse rows, one 64-bit row every 0x200 bytes.
    pub const FUSES: u64 = 0x200_0002_0000;
    pub const FUSES_SIZE: u64 = 12 * 0x200;
    /// Its highest bit is set while fuses are burned (observed).
    pub const FUSE_POWER: u64 = 0x200_0002_2018;
    /// Hardware random number generator: each 64-bit read returns fresh bits.
    pub const RNG: u64 = 0x200_0002_6000;
    pub const RNG_SIZE: u64 = 0x100;
    /// A value the CPU's security engine works out about itself (one 64-bit
    /// register). It is not in the NAND, so it has to come from the user.
    pub const SECURITY_VALUE: u64 = 0x200_0002_50B8;
    /// POST code register: boot code writes progress codes in the top byte.
    pub const POST: u64 = 0x200_0006_1010;
    /// The NAND flash, memory-mapped read-only.
    pub const NAND: u64 = 0x200_C800_0000;
    pub const NAND_WINDOW: u64 = 0x0400_0000;
    /// Protected views of DRAM: 0x1KK_AAAA_AAAA reaches DRAM address
    /// AAAA_AAAA, with KK selecting how the memory controller protects it
    /// (hashing/encryption per page on hardware; not modeled, every view
    /// sees the same plaintext). CB_B uses this range before DRAM is
    /// trained, which works because lines it dcbz's stay in L2 (cache as
    /// RAM); CD maps pages at 0x150_.. and 0x160_.. once DRAM is up.
    pub const PROTECTED: u64 = 0x100_0000_0000;
    pub const PROTECTED_SIZE: u64 = 0x100_0000_0000;
    /// A further DRAM view above the SoC range: the hypervisor copies the
    /// kernel image through 0x300_0004_0000 (DRAM 0x4_0000, where the
    /// kernel's 0x8004_0000 base lands). Its attribute meaning is not
    /// known yet; it is modeled like the protected views.
    pub const DRAM_VIEW3: u64 = 0x300_0000_0000;
    /// The protected views boot code runs from before DRAM init.
    pub const CACHE_RAM: u64 = 0x170_0000_0000;
    pub const CACHE_RAM_SIZE: u64 = 0x10_0000_0000;
    /// Where CB_B decrypts CD and runs it (a 64 KB page it maps in the TLB).
    pub const CD_LOAD: u64 = 0x17C_0400_0000;
    /// I/O space (PCI config, device BARs, flash) in the low 4 GB; also
    /// reachable as SOC_PREFIX | address.
    pub const IO_LOW: u64 = 0xC000_0000;
    pub const IO_SIZE: u64 = 0x4000_0000;
    pub const SOC_PREFIX: u64 = 0x200_0000_0000;
    /// Control/status of the indirect register port at 0xE400_15E0.
    pub const PORT_15EC: u64 = 0x200_E400_15EC;
    /// PCI configuration space.
    pub const PCI_CONFIG: u64 = 0x200_D000_0000;
    /// The PCI bridge's interrupt routing: one 32-bit little-endian
    /// register per device interrupt at +0x10 + 4 * irq. Bits: 0x0080_0000
    /// enable, 0x3F00 target threads, 0x3F priority >> 2 (layout from the
    /// Linux port; the kernel's values match it).
    pub const IRQ_ROUTE: u64 = 0x200_EA00_0010;
    /// The serial port (in the SMC's PCI block): RX data at +0, TX data
    /// at +4 (the byte in bits 24..31 of a big-endian word, as XeLL and
    /// Linux write it), status at +8: 0x0200_0000 TX ready, 0x0100_0000
    /// RX data waiting (big-endian view; drivers that read it with a
    /// byte-reversed load see 0x2 / 0x1). +0xC sets the baud rate.
    pub const UART_RX: u64 = 0x200_EA00_1010;
    pub const UART_TX: u64 = 0x200_EA00_1014;
    pub const UART_STATUS: u64 = 0x200_EA00_1018;
    /// Clock interrupt control: the kernel's 1 ms tick handler writes 1
    /// here to acknowledge and re-arm the clock.
    pub const CLOCK_CTRL: u64 = 0x200_EA00_106C;
    /// CPU clock generator: control/status and the PLL setting.
    pub const PLL_STATUS: u64 = 0x200_0005_6020;
    pub const PLL_CONFIG: u64 = 0x200_0006_1188;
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

/// Which accesses to report: stores to memory, and loads and stores of
/// device registers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Watch {
    Range(u64, u64),
    /// Stores whose data contains these bytes.
    Bytes(Vec<u8>),
}

pub struct Soc {
    /// Boot ROM contents. The real ROM is not available; the boot harness
    /// fills in only the data later stages read from it (see `hle_rom`).
    pub rom: Vec<u8>,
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
    /// See [`phys::SECURITY_VALUE`]; 0 if the user has not given it.
    pub security_value: u64,
    /// The most recent device accesses (bounded).
    pub mmio_log: std::collections::VecDeque<MmioAccess>,
    /// Access counts per 4 KB device page: (reads, writes).
    pub mmio_counts: BTreeMap<u64, (u64, u64)>,
    /// RNG state (xorshift; deterministic so runs are reproducible).
    pub rng_state: u64,
    /// Every POST code written, in order.
    pub post: Vec<u8>,
    /// Register blocks modeled as plain latches (writes stored, reads
    /// return the last value written, default 0), every access logged.
    /// For on-die blocks whose function is not known yet.
    pub latch_regions: Vec<(u64, u64, &'static str)>,
    pub latches: BTreeMap<u64, u64>,
    /// Accesses to report, and the latest one that matched: address, data.
    pub watch: Option<Watch>,
    pub watch_hit: Option<(u64, Vec<u8>)>,
    pub smc: crate::smc::Smc,
    pub iic: crate::iic::Iic,
    /// Everything written to the serial port.
    pub uart_out: Vec<u8>,
    pub pci: crate::pci::Pci,
    pub sfcx: crate::sfcx::Sfcx,
    /// In place of `sfcx` on a console with an eMMC chip.
    pub emmc: Option<crate::emmc::Emmc>,
    pub gpu: crate::gpu::Gpu,
    pub usb: crate::usb::Usb,
    pub enet: crate::enet::Enet,
    pub audio: crate::audio::Audio,
    pub xma: crate::xma::Xma,
    pub hdd: crate::ata::Port<crate::disk::Disk>,
    pub dvd: crate::ata::Port<crate::dvd::Dvd>,
    /// Spare (metadata) bytes of each NAND page, when the dump has them.
    pub nand_spare: Vec<[u8; 16]>,
    /// The pages of its flash that the console has written or erased since this was
    /// last cleared.
    pub nand_changed: BTreeSet<u32>,
    /// What the console's settings say about its start, if it was given others to start
    /// the disc this once. For whoever keeps its settings, also those of a saved state.
    pub chosen_start: Option<u32>,
    pub code: crate::code::CodeMap,
}

impl Soc {
    pub fn new(nand: Vec<u8>, fuses: [u64; 12]) -> Self {
        let mut s = Soc {
            rom: vec![0; phys::ROM_SIZE as usize],
            ram: vec![0; phys::RAM_SIZE as usize],
            sram: vec![0; phys::SRAM_SIZE as usize],
            fuses,
            nand,
            strict: true,
            stub_regs: BTreeMap::new(),
            security_value: 0,
            mmio_log: Default::default(),
            mmio_counts: BTreeMap::new(),
            rng_state: 0x9E37_79B9_7F4A_7C15,
            post: Vec::new(),
            // On-die register space above the fuses/RNG. POST is handled
            // before this. Narrowed into real devices as their behavior is
            // learned.
            latch_regions: vec![
                (phys::FUSES + phys::FUSES_SIZE, 0x200_0010_0000 - (phys::FUSES + phys::FUSES_SIZE), "on-die registers above the fuses"),
                (phys::SOC_PREFIX | phys::IO_LOW, phys::IO_SIZE, "I/O space"),
            ],
            latches: BTreeMap::new(),
            watch: None,
            watch_hit: None,
            smc: Default::default(),
            iic: Default::default(),
            uart_out: Vec::new(),
            pci: crate::pci::Pci::new(crate::pci::gpu_id::SLIM),
            sfcx: Default::default(),
            emmc: None,
            gpu: Default::default(),
            usb: Default::default(),
            enet: Default::default(),
            audio: Default::default(),
            xma: Default::default(),
            hdd: crate::ata::Port::new(Default::default()),
            dvd: crate::ata::Port::new(Default::default()),
            nand_spare: Vec::new(),
            nand_changed: BTreeSet::new(),
            chosen_start: None,
            code: Default::default(),
        };
        s.init_status();
        s
    }

    /// Keep the flash on an eMMC chip instead of raw NAND.
    pub fn fit_emmc(&mut self) {
        self.emmc = Some(Default::default());
        self.pci.set_revision(0, 0, crate::emmc::BRIDGE_REVISION);
    }

    /// Seed device status registers whose reset values follow from the
    /// fuses. Each entry records what boot code was observed to check.
    pub fn init_status(&mut self) {
        // SoC control 0x61000 bit 61 mirrors "fuse row 0 has bits burned
        // below its top byte". CB_B 13181 panics if they disagree.
        let mut v = 0u64;
        if self.fuses[0] & 0x00FF_FFFF_FFFF_FFFF != 0 {
            v |= 1 << 61;
        }
        self.latches.insert(0x200_0006_1000, v);
    }

    #[cold]
    fn check_watch(&mut self, addr: u64, data: &[u8]) {
        let hit = match self.watch.as_ref().unwrap() {
            Watch::Range(lo, hi) => addr < *hi && addr + data.len() as u64 > *lo,
            Watch::Bytes(b) => data.windows(b.len()).any(|w| w == b),
        };
        if hit {
            self.watch_hit = Some((addr, data.to_vec()));
        }
    }

    /// A 32-bit little-endian device register as last written.
    pub fn reg_le32(&self, addr: u64) -> u32 {
        (self.latches.get(&addr).copied().unwrap_or(0) as u32).swap_bytes()
    }

    /// Assert device interrupt `irq` at the PCI bridge: raise it on the
    /// threads its routing register names. False if it is not routed.
    pub fn bridge_irq(&mut self, irq: u64) -> bool {
        let r = self.reg_le32(phys::IRQ_ROUTE + 4 * irq);
        if r & 0x0080_0000 == 0 {
            return false;
        }
        let prio = ((r & 0x3F) << 2) as u8;
        let targets = (r >> 8) & 0x3F;
        for t in 0..crate::iic::THREADS {
            if targets & (1 << t) != 0 {
                self.iic.raise(t, prio);
            }
        }
        true
    }

    pub(crate) fn smc_irq(&mut self) {
        if std::mem::take(&mut self.smc.irq_request) {
            self.bridge_irq(crate::smc::IRQ);
        }
    }

    /// Deliver pending GPU interrupts: the command processor's to each
    /// thread in the packet's mask, the display's to its fixed thread.
    pub fn gpu_irq(&mut self) {
        let mask = std::mem::take(&mut self.gpu.cp_irq);
        for t in 0..crate::iic::THREADS {
            if mask >> t & 1 != 0 {
                self.iic.raise(t, crate::iic::prio::GPU_CP);
            }
        }
        if std::mem::take(&mut self.gpu.display_irq) {
            self.iic.raise(crate::display::IRQ_THREAD, crate::iic::prio::DISPLAY);
        }
    }

    pub fn display_tick(&mut self, ticks: u64) {
        self.gpu.display_tick(ticks);
        self.gpu_irq();
    }

    /// Have the command processor do what it put off; see
    /// [`Gpu::catch_up`](crate::gpu::Gpu::catch_up).
    pub fn gpu_catch_up(&mut self, beside: bool) {
        self.gpu.catch_up(beside, &mut self.ram);
        self.gpu_irq();
    }

    #[inline]
    pub(crate) fn before_access(&mut self, at: usize, len: usize, write: bool) {
        let g = &mut self.gpu.renderer;
        if write { g.before_write(at, len, &mut self.ram) } else { g.before_read(at, len, &mut self.ram) }
    }

    /// Get everything the graphics card holds into `ram` and the saved
    /// state.
    pub fn sync(&mut self) {
        self.gpu.renderer.sync(&mut self.ram);
    }

    /// The part of `ram` that recompiled code must not write to directly
    /// (1) or not even read (2), given a host address in it.
    pub fn claim(&self, host: u64) -> u8 {
        let at = host.wrapping_sub(self.ram.as_ptr() as u64) as usize;
        match self.gpu.renderer.pages() {
            Some(p) if at < self.ram.len() => (p.pending(at, 1) || p.reported(at, 1)) as u8 + p.watched(at, 1) as u8,
            _ => 0,
        }
    }

    pub fn usb_tick(&mut self, ticks: u64) {
        self.usb.tick(ticks, &mut Shared { ram: &mut self.ram, graphics: &mut self.gpu.renderer });
        self.usb_irq();
    }

    pub fn audio_tick(&mut self, ticks: u64) {
        self.audio.tick(ticks, &mut Shared { ram: &mut self.ram, graphics: &mut self.gpu.renderer });
        self.audio_irq();
    }

    fn audio_irq(&mut self) {
        if std::mem::take(&mut self.audio.irq_request) {
            self.bridge_irq(crate::audio::IRQ);
        }
    }

    /// Plug the controller in or pull it out.
    pub fn plug_pad(&mut self, on: bool) {
        self.usb.plug(on);
        self.usb_irq();
    }

    /// As [`Usb::plug_drive`](crate::usb::Usb::plug_drive).
    pub fn plug_drive(&mut self, image: DiskImage) -> Result<(), DiskImage> {
        let done = self.usb.plug_drive(image);
        self.usb_irq();
        done
    }

    /// As [`Usb::pull_drive`](crate::usb::Usb::pull_drive).
    pub fn pull_drive(&mut self, path: &Path) -> Option<DiskImage> {
        let image = self.usb.pull_drive(path);
        self.usb_irq();
        image
    }

    fn usb_irq(&mut self) {
        for irq in self.usb.take_irqs().into_iter().flatten() {
            self.bridge_irq(irq);
        }
    }

    /// Let a parked command processor retry its wait.
    pub fn gpu_poll(&mut self) {
        if self.gpu.stalled {
            self.gpu.run(&mut self.ram);
            self.gpu_irq();
        }
    }

    /// Whether the kernel has the clock interrupt armed.
    pub fn clock_enabled(&self) -> bool {
        self.reg_le32(phys::CLOCK_CTRL) & 1 != 0
    }

    /// Read without side effects (for traces and debuggers).
    pub fn peek_u32(&self, addr: u64) -> Option<u32> {
        let addr = unalias(addr);
        if (phys::ROM..phys::ROM + phys::ROM_SIZE).contains(&addr) {
            let o = (addr - phys::ROM) as usize;
            return self.rom.get(o..o + 4).map(|b| u32::from_be_bytes(b.try_into().unwrap()));
        }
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
        // The addresses of its bits, for burning, all read as the whole row: the
        // console looks at the one it has burned (observed).
        let within = (off % 8) as usize;
        if row >= 12 || within + buf.len() > 8 {
            return false;
        }
        let bytes = self.fuses[row].to_be_bytes();
        buf.copy_from_slice(&bytes[within..within + buf.len()]);
        true
    }

    /// Writing 1 burns one bit. Each has 8 bytes of its row, the highest bit first
    /// (observed: a console that starts a new update burns a digit for it so). It
    /// lasts as long as the machine, see [`crate::fuses`].
    fn fuse_write(&mut self, addr: u64, data: &[u8]) -> bool {
        let off = addr - phys::FUSES;
        let powered = self.latches.get(&phys::FUSE_POWER).is_some_and(|v| v >> 63 != 0);
        let Ok(value) = data.try_into().map(u64::from_be_bytes) else { return false };
        if !off.is_multiple_of(8) {
            return false;
        }
        if powered && value == 1 {
            self.fuses[(off / 0x200) as usize] |= 1 << (63 - off % 0x200 / 8);
        }
        true
    }

    pub const MMIO_LOG_LEN: usize = 4096;

    pub(crate) fn log_access(&mut self, a: MmioAccess) {
        if self.watch.is_some() {
            self.check_watch(a.addr, &a.value.to_be_bytes()[8 - a.size.min(8)..]);
        }
        let c = self.mmio_counts.entry(a.addr & !0xFFF).or_default();
        if a.write {
            c.1 += 1
        } else {
            c.0 += 1
        }
        if self.mmio_log.len() == Self::MMIO_LOG_LEN {
            self.mmio_log.pop_front();
        }
        self.mmio_log.push_back(a);
    }

    fn latch_region(&self, addr: u64) -> bool {
        self.latch_regions.iter().any(|&(b, l, _)| addr >= b && addr - b < l)
    }

    fn mmio(&mut self, addr: u64, buf: &mut [u8], write: bool, data: &[u8]) -> Result<(), BusFault> {
        let size = buf.len().max(data.len());
        let fault = BusFault { addr, size: size as u8, write };
        if crate::smc::Smc::handles(addr) && size == 4 {
            // Status registers are little-endian PCI registers; the data
            // FIFOs carry message bytes in memory order.
            let le = crate::smc::Smc::is_status(addr);
            let value = if write {
                let b: [u8; 4] = data.try_into().unwrap();
                let v = if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) };
                self.smc.write32(addr, v);
                v
            } else {
                let v = self.smc.read32(addr);
                buf.copy_from_slice(&if le { v.to_le_bytes() } else { v.to_be_bytes() });
                v
            };
            self.log_access(MmioAccess { addr, size, write, value: value as u64 });
            self.smc_irq();
            return Ok(());
        }
        if let Some(emmc) = self.emmc.as_mut().filter(|_| crate::sfcx::Sfcx::handles(addr) && size == 4) {
            let offset = addr - crate::emmc::BASE;
            let value = if write {
                let v = u32::from_le_bytes(data.try_into().unwrap());
                emmc.write(offset, v, &mut self.nand, &mut Shared { ram: &mut self.ram, graphics: &mut self.gpu.renderer });
                let wrote = std::mem::take(&mut emmc.wrote);
                self.nand_changed.extend(wrote.step_by(crate::sfcx::PAGE).map(|at| (at / crate::sfcx::PAGE) as u32));
                v
            } else {
                let v = emmc.read(offset);
                buf.copy_from_slice(&v.to_le_bytes());
                v
            };
            let irq = std::mem::take(&mut emmc.irq_request);
            if offset != crate::emmc::DATA {
                self.log_access(MmioAccess { addr, size, write, value: value as u64 });
            }
            if irq {
                self.bridge_irq(crate::emmc::IRQ);
            }
            return Ok(());
        }
        if crate::sfcx::Sfcx::handles(addr) && size == 4 {
            let value = if write {
                let v = u32::from_le_bytes(data.try_into().unwrap());
                let mut flash = crate::sfcx::Flash { data: &mut self.nand, spare: &mut self.nand_spare, changed: &mut self.nand_changed };
                self.sfcx.write(addr, v, &mut flash, &mut Shared { ram: &mut self.ram, graphics: &mut self.gpu.renderer });
                v
            } else {
                let v = self.sfcx.read(addr);
                buf.copy_from_slice(&v.to_le_bytes());
                v
            };
            if addr - crate::sfcx::BASE != crate::sfcx::DATA && !(write && addr - crate::sfcx::BASE == crate::sfcx::COMMAND && value == 0) {
                self.log_access(MmioAccess { addr, size, write, value: value as u64 });
            }
            if self.sfcx.irq_request {
                self.sfcx.irq_request = false;
                self.bridge_irq(crate::sfcx::IRQ);
            }
            return Ok(());
        }
        if crate::usb::Usb::handles(addr) && size == 4 {
            let value = if write {
                let v = u32::from_le_bytes(data.try_into().unwrap());
                self.usb.write(addr, v);
                self.usb_irq();
                v
            } else {
                let v = self.usb.read(addr);
                buf.copy_from_slice(&v.to_le_bytes());
                v
            };
            self.log_access(MmioAccess { addr, size, write, value: value as u64 });
            return Ok(());
        }
        if crate::xma::Xma::handles(addr) && size == 4 {
            let value = if write {
                let v = u32::from_le_bytes(data.try_into().unwrap());
                self.xma.write(addr, v, &mut Shared { ram: &mut self.ram, graphics: &mut self.gpu.renderer });
                v
            } else {
                let v = self.xma.read(addr);
                buf.copy_from_slice(&v.to_le_bytes());
                v
            };
            self.log_access(MmioAccess { addr, size, write, value: value as u64 });
            return Ok(());
        }
        if crate::audio::Audio::handles(addr) && size == 4 {
            let value = if write {
                let v = u32::from_le_bytes(data.try_into().unwrap());
                self.audio.write(addr, v);
                self.audio_irq();
                v
            } else {
                let v = self.audio.read(addr);
                buf.copy_from_slice(&v.to_le_bytes());
                v
            };
            self.log_access(MmioAccess { addr, size, write, value: value as u64 });
            return Ok(());
        }
        if crate::sata::handles(addr) {
            self.sata_access(addr, buf, write, data);
            return Ok(());
        }
        if addr == crate::enet::MDIO && size == 4 {
            let value = if write {
                let v = u32::from_le_bytes(data.try_into().unwrap());
                self.enet.write_mdio(v);
                v
            } else {
                let v = self.enet.read_mdio();
                buf.copy_from_slice(&v.to_le_bytes());
                v
            };
            self.log_access(MmioAccess { addr, size, write, value: value as u64 });
            return Ok(());
        }
        if crate::gpu::Gpu::handles(addr) && size == 4 {
            let value = if write {
                let v = u32::from_be_bytes(data.try_into().unwrap());
                self.gpu.write(addr, v, &mut self.ram);
                v
            } else {
                let v = self.gpu.read(addr);
                buf.copy_from_slice(&v.to_be_bytes());
                v
            };
            self.log_access(MmioAccess { addr, size, write, value: value as u64 });
            self.gpu_irq();
            return Ok(());
        }
        if crate::pci::Pci::handles(addr) {
            let value = if write {
                self.pci.write(addr, data);
                let mut b = [0u8; 8];
                b[..size.min(8)].copy_from_slice(&data[..size.min(8)]);
                u64::from_le_bytes(b)
            } else {
                self.pci.read(addr, buf);
                let mut b = [0u8; 8];
                b[..size.min(8)].copy_from_slice(&buf[..size.min(8)]);
                u64::from_le_bytes(b)
            };
            self.log_access(MmioAccess { addr, size, write, value });
            return Ok(());
        }
        if (addr == phys::UART_TX || addr == phys::UART_STATUS || addr == phys::UART_RX) && size == 4 {
            let value = if write {
                if addr == phys::UART_TX {
                    self.uart_out.push(data[0]);
                }
                u32::from_be_bytes(data.try_into().unwrap()) as u64
            } else {
                let v: u32 = if addr == phys::UART_STATUS { 0x0200_0000 } else { 0 };
                buf.copy_from_slice(&v.to_be_bytes());
                v as u64
            };
            if addr != phys::UART_STATUS {
                self.log_access(MmioAccess { addr, size, write, value });
            }
            return Ok(());
        }
        if crate::iic::Iic::handles(addr) && (size == 8 || size == 4) {
            let reg = addr & !7;
            let value = if write {
                let mut b = [0u8; 8];
                b[8 - size..].copy_from_slice(data);
                let v = u64::from_be_bytes(b);
                self.iic.write(reg, v);
                v
            } else {
                let v = self.iic.read(reg);
                let part = if size == 8 {
                    v
                } else if addr & 4 != 0 {
                    v & 0xFFFF_FFFF
                } else {
                    v >> 32
                };
                buf.copy_from_slice(&part.to_be_bytes()[8 - size..]);
                v
            };
            self.log_access(MmioAccess { addr, size, write, value });
            return Ok(());
        }
        // Indirect register port at 0xE400_15E0 (address) / 15E4 (data) /
        // 15EC (control+status). The hardware-init script starts an
        // operation through 15EC and waits for status 4 in bits 8-11
        // ("complete"); anything else sends it to its hang-on-failure path.
        // Operations complete instantly here.
        // Its result/error register: the script's last check before its
        // "exit: success" command requires it to read 0.
        if addr == phys::PORT_15EC - 4 && size == 4 && !write {
            buf.fill(0);
            self.log_access(MmioAccess { addr, size, write, value: 0 });
            return Ok(());
        }
        if addr == phys::PORT_15EC && size == 4 && !write {
            // Latches hold bytes in bus order; this register is little-endian.
            let last = (self.latches.get(&addr).copied().unwrap_or(0) as u32).swap_bytes();
            let v = (last & !0xF00) | 0x400;
            buf.copy_from_slice(&v.to_le_bytes());
            self.log_access(MmioAccess { addr, size, write, value: v as u64 });
            return Ok(());
        }
        if addr == phys::SECURITY_VALUE && size == 8 && !write {
            buf.copy_from_slice(&self.security_value.to_be_bytes());
            self.log_access(MmioAccess { addr, size, write, value: self.security_value });
            return Ok(());
        }
        // Fixed register values override latches (reads), writes are logged.
        if let Some(&v) = self.stub_regs.get(&addr) {
            if !write {
                let b = v.to_le_bytes();
                for (d, s) in buf.iter_mut().zip(b.iter().chain(std::iter::repeat(&0))) {
                    *d = *s;
                }
            }
            self.log_access(MmioAccess { addr, size, write, value: v });
            return Ok(());
        }
        if self.latch_region(addr) && size <= 8 {
            let value = if write {
                let mut b = [0u8; 8];
                b[8 - size..].copy_from_slice(data);
                let mut v = u64::from_be_bytes(b);
                // Clock generator: writing the control register at
                // 0x5_6020 drops the "locked" status bit (0x2000) while
                // the PLL is reprogrammed; a new setting written to
                // 0x6_1188 relocks it at once. The hypervisor waits for
                // the bit to clear, then to come back.
                if addr == phys::PLL_STATUS {
                    v &= !PLL_LOCKED;
                } else if addr == phys::PLL_CONFIG {
                    let st = self.latches.entry(phys::PLL_STATUS).or_insert(0);
                    *st |= PLL_LOCKED;
                    // With 0x1_0000 set in the control register the relock
                    // also raises an interrupt, priority in the low byte.
                    // The hypervisor uses it to wake thread 0 from the
                    // sleep it enters while the clock changes.
                    if *st & PLL_IRQ_EN != 0 {
                        let prio = (*st & 0x7C) as u8;
                        self.iic.raise(0, prio);
                    }
                }
                self.latches.insert(addr, v);
                v
            } else {
                let v = self.latches.get(&addr).copied().unwrap_or(0);
                buf.copy_from_slice(&v.to_be_bytes()[8 - size..]);
                v
            };
            self.log_access(MmioAccess { addr, size, write, value });
            return Ok(());
        }
        if self.strict {
            return Err(fault);
        }
        let value = if write {
            let n = data.len().min(8);
            let mut b = [0u8; 8];
            b[8 - n..].copy_from_slice(&data[..n]);
            u64::from_be_bytes(b)
        } else {
            buf.fill(0);
            0
        };
        self.log_access(MmioAccess { addr, size, write, value });
        Ok(())
    }
}

/// PLL_STATUS bit: the clock generator is locked.
const PLL_LOCKED: u64 = 0x2000;
/// PLL_STATUS bit: interrupt when the PLL relocks.
const PLL_IRQ_EN: u64 = 0x1_0000;

/// The backing address of a physical address: DRAM views collapse to
/// DRAM, the SRAM alias to SRAM, unprefixed I/O gains the SoC prefix.
pub fn unalias(addr: u64) -> u64 {
    let addr = if (phys::PROTECTED..phys::PROTECTED + phys::PROTECTED_SIZE).contains(&addr)
        || (phys::DRAM_VIEW3..phys::DRAM_VIEW3 + phys::PROTECTED_SIZE).contains(&addr)
    {
        // The memory controller decodes 29 bits of DRAM address (512 MB
        // fitted): the hypervisor reaches kernel page 0x801D_4000 this
        // way, the kernel's own mapping of physical 0x1D_4000.
        addr & (phys::RAM_SIZE - 1)
    } else {
        addr
    };
    if (phys::SRAM_ALIAS..phys::SRAM_ALIAS + phys::SRAM_SIZE).contains(&addr) {
        addr - phys::SRAM_ALIAS + phys::SRAM
    } else if (phys::RAM_SIZE..phys::RAM_MIRROR_END).contains(&addr) {
        // Above the fitted 512 MB the DRAM address decode wraps (assumed;
        // CB_B's memory init probes 0x2000_1800).
        addr % phys::RAM_SIZE
    } else if (phys::IO_LOW..phys::IO_LOW + phys::IO_SIZE).contains(&addr) {
        // I/O space is reachable with or without the SoC prefix.
        addr | phys::SOC_PREFIX
    } else {
        addr
    }
}

/// See [`Bus::code_addr`].
pub fn code_addr(addr: u64) -> Option<u32> {
    let addr = unalias(addr);
    if addr < phys::RAM_SIZE {
        Some(addr as u32)
    } else {
        let o = addr.checked_sub(phys::SRAM).filter(|&o| o < phys::SRAM_SIZE)?;
        Some((phys::RAM_SIZE + o) as u32)
    }
}

impl Bus for Soc {
    fn ram_page(&mut self, addr: u64, write: bool, slot: usize) -> Option<(*mut u8, bool)> {
        let at = self.code_addr(addr)? & !0xFFF;
        let code = self.code.in_page(at);
        if write && code {
            return None;
        }
        Some(match (at as usize).checked_sub(phys::RAM_SIZE as usize) {
            Some(o) => (self.sram[o..].as_mut_ptr(), !code),
            None => {
                // The rest of the page can be used without waiting for the card.
                if self.gpu.renderer.pages().is_some_and(|p| p.partly(at as usize)) {
                    return None;
                }
                self.before_access(at as usize, 0x1000, write);
                let pages = self.gpu.renderer.pages();
                let writable = !code && pages.is_none_or(|p| !p.watched(at as usize, 0x1000));
                if writable && let Some(p) = pages {
                    p.slots().hold(at as usize >> 12, slot);
                }
                (self.ram[at as usize..].as_mut_ptr(), writable)
            }
        })
    }

    fn code_addr(&self, addr: u64) -> Option<u32> {
        code_addr(addr)
    }

    fn code_changed(&mut self, addr: u64) {
        if let Some(at) = self.code_addr(addr) {
            self.code.written(at, 128);
        }
    }

    /// Whether anything changed since a reservation in a parallel round,
    /// which has a mark, is known only there.
    fn store_reserved(&mut self, addr: u64, data: &[u8], _old: u64, mark: u64) -> Result<bool, BusFault> {
        if mark != 0 {
            return Ok(false);
        }
        self.write(addr, data).map(|()| true)
    }

    fn attention(&self) -> bool {
        self.iic.dirty || !self.code.stale.is_empty() || self.gpu.renderer.claims()
    }

    fn read(&mut self, addr: u64, buf: &mut [u8]) -> Result<(), BusFault> {
        let addr = unalias(addr);
        let n = buf.len();
        let fault = BusFault { addr, size: n as u8, write: false };
        if addr + n as u64 <= phys::RAM + phys::RAM_SIZE {
            self.before_access(addr as usize, n, false);
            buf.copy_from_slice(&self.ram[addr as usize..addr as usize + n]);
            return Ok(());
        }
        if addr >= phys::SRAM && addr + n as u64 <= phys::SRAM + phys::SRAM_SIZE {
            let o = (addr - phys::SRAM) as usize;
            buf.copy_from_slice(&self.sram[o..o + n]);
            return Ok(());
        }
        if addr >= phys::ROM && addr + n as u64 <= phys::ROM + phys::ROM_SIZE {
            let o = (addr - phys::ROM) as usize;
            buf.copy_from_slice(&self.rom[o..o + n]);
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
        let addr = unalias(addr);
        let n = data.len();
        if addr + n as u64 <= phys::RAM + phys::RAM_SIZE {
            self.before_access(addr as usize, n, true);
            self.ram[addr as usize..addr as usize + n].copy_from_slice(data);
            self.code.written(addr as u32, n);
            if self.watch.is_some() {
                self.check_watch(addr, data);
            }
            return Ok(());
        }
        if addr >= phys::SRAM && addr + n as u64 <= phys::SRAM + phys::SRAM_SIZE {
            let o = (addr - phys::SRAM) as usize;
            self.sram[o..o + n].copy_from_slice(data);
            self.code.written(phys::RAM_SIZE as u32 + o as u32, n);
            return Ok(());
        }
        if (phys::FUSES..phys::FUSES + phys::FUSES_SIZE).contains(&addr) {
            return if self.fuse_write(addr, data) { Ok(()) } else { Err(BusFault { addr, size: n as u8, write: true }) };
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

xe_state::state!(Soc {
    rom, ram, sram, fuses, nand, rng_state, post, latches, smc, iic, uart_out, pci, sfcx, emmc, gpu, usb, enet, audio, xma, hdd, dvd, nand_spare, nand_changed, chosen_start, code,
} skip { strict, stub_regs, security_value, mmio_log, mmio_counts, latch_regions, watch, watch_hit });
