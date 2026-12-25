//! The interpreter: fetch, decode and execute one instruction at a time.

use crate::Halt;
use crate::bus::Bus;
use crate::insn::{Insn, mask64};
use crate::state::{Event, Thread, Xer, irq, msr, spr};

pub mod d3d;
mod fpu;
mod round;
mod vmx;

/// Interrupt vector offsets.
#[allow(dead_code)]
pub mod vector {
    pub const SYSTEM_RESET: u64 = 0x100;
    pub const MACHINE_CHECK: u64 = 0x200;
    pub const DSI: u64 = 0x300;
    pub const ISI: u64 = 0x400;
    pub const EXTERNAL: u64 = 0x500;
    pub const ALIGNMENT: u64 = 0x600;
    pub const PROGRAM: u64 = 0x700;
    pub const FP_UNAVAILABLE: u64 = 0x800;
    pub const DECREMENTER: u64 = 0x900;
    pub const HDECREMENTER: u64 = 0x980;
    pub const SYSCALL: u64 = 0xC00;
    pub const TRACE: u64 = 0xD00;
    pub const VMX_UNAVAILABLE: u64 = 0xF20;
}

/// Program interrupt reasons, as SRR1 bits.
#[allow(dead_code)]
mod srr1 {
    pub const FP_ENABLED: u64 = 1 << 20;
    pub const ILLEGAL: u64 = 1 << 19;
    pub const PRIVILEGED: u64 = 1 << 18;
    pub const TRAP: u64 = 1 << 17;
    /// SRR1 bits an interrupt overwrites with its reason (33-36, 42-47).
    pub const REASON_MASK: u64 = 0x0000_0000_783F_0000;
}

/// Everything that can interrupt normal sequential execution.
pub(crate) enum Exc {
    Halt(Halt),
    Interrupt {
        vector: u64,
        srr1: u64,
        hv: bool,
    },
    /// Data storage interrupt: DAR and DSISR to report.
    Dsi {
        dar: u64,
        dsisr: u64,
    },
}

impl From<Halt> for Exc {
    fn from(h: Halt) -> Self {
        Exc::Halt(h)
    }
}

#[derive(Clone, Copy, Debug)]
enum Access {
    Fetch,
    Read,
    Write,
}

type R<T> = Result<T, Exc>;

/// LPCR[LPES1]: set = OS-class interrupts stay with the OS.
const LPCR_LPES1: u64 = 0x4;
/// DSISR / SRR1 bit: no translation found for the address.
const NO_TRANSLATION: u64 = 0x4000_0000;
/// SLB flag: the segment has large pages.
const SLB_LARGE: u64 = 0x100;
/// DSISR bit: the access was a store.
const DSISR_STORE: u64 = 0x0200_0000;

/// Opcode-31 XO-form arithmetic (the 9-bit extended opcode, OE stripped).
const XO_ARITH: [u32; 21] = [8, 9, 10, 11, 40, 73, 75, 104, 136, 138, 200, 202, 232, 233, 234, 235, 266, 457, 459, 489, 491];

impl Thread {
    /// Execute up to `max` instructions. Returns how many ran.
    pub fn run(&mut self, bus: &mut dyn Bus, max: u64) -> Result<u64, Halt> {
        for _ in 0..max {
            self.step(bus)?;
        }
        Ok(max)
    }

    /// Advance the time base and decrementers by `ticks`.
    pub fn tick(&mut self, ticks: u64) {
        self.tb = self.tb.wrapping_add(ticks);
        let dec = self.sprs[spr::DEC as usize] as u32;
        let new = dec.wrapping_sub(ticks as u32);
        // The decrementer interrupts when its sign bit goes from 0 to 1.
        if (dec as i32) >= 0 && (new as i32) < 0 {
            self.irq |= irq::DECREMENTER;
        }
        self.sprs[spr::DEC as usize] = new as u64;
        let hdec = self.sprs[spr::HDEC as usize] as u32;
        let hnew = hdec.wrapping_sub(ticks as u32);
        if (hdec as i32) >= 0 && (hnew as i32) < 0 {
            self.irq |= irq::HDECREMENTER;
        }
        self.sprs[spr::HDEC as usize] = hnew as u64;
    }

    /// Execute one instruction (or take one pending interrupt).
    pub fn step(&mut self, bus: &mut dyn Bus) -> Result<(), Halt> {
        if self.irq != 0 && self.take_pending_interrupt() {
            return Ok(());
        }
        let pc = self.pc;
        match self.fetch(bus, pc) {
            Ok(w) => self.execute_at_pc(bus, w),
            Err(e) => {
                self.insn = 0;
                self.finish(pc, Err(e))
            }
        }
    }

    /// Execute `w` as the instruction at the pc.
    pub fn execute_at_pc(&mut self, bus: &mut dyn Bus, w: u32) -> Result<(), Halt> {
        self.insn = w;
        let pc = self.pc;
        let result = self.execute(bus, pc, Insn(w));
        self.finish(pc, result)
    }

    /// Move on from the instruction at `pc`.
    #[inline]
    fn finish(&mut self, pc: u64, result: R<u64>) -> Result<(), Halt> {
        match result {
            Ok(next) => {
                self.pc = next;
                self.icount += 1;
                Ok(())
            }
            Err(Exc::Halt(h)) => Err(h),
            Err(Exc::Dsi { dar, dsisr }) => {
                self.sprs[spr::DAR as usize] = dar;
                self.sprs[spr::DSISR as usize] = dsisr;
                if dsisr & NO_TRANSLATION != 0 {
                    self.tlb_class = self.class_of(dar);
                }
                self.interrupt(vector::DSI, pc, 0, false);
                self.icount += 1;
                Ok(())
            }
            Err(Exc::Interrupt { vector, srr1, hv }) => {
                // Faulting instructions report their own address, except
                // sc which reports the following one.
                let ret = if vector == vector::SYSCALL { self.ea(pc.wrapping_add(4)) } else { pc };
                if vector == vector::ISI && srr1 & NO_TRANSLATION != 0 {
                    self.tlb_class = self.class_of(self.ea(pc));
                }
                self.interrupt(vector, ret, srr1, hv);
                self.icount += 1;
                Ok(())
            }
        }
    }

    /// The hypervisor decrementer is enabled by LPCR[HDICE] and fires
    /// whenever not in HV, or in HV with EE.
    fn hdec_due(&self) -> bool {
        self.irq & irq::HDECREMENTER != 0 && self.sprs[spr::LPCR as usize] & 1 != 0 && (self.msr & msr::HV == 0 || self.msr & msr::EE != 0)
    }

    /// Whether an interrupt will be taken before the next instruction.
    #[inline]
    pub fn interrupt_due(&self) -> bool {
        self.irq != 0 && (self.hdec_due() || self.msr & msr::EE != 0 && self.irq & (irq::EXTERNAL | irq::DECREMENTER) != 0)
    }

    pub fn take_pending_interrupt(&mut self) -> bool {
        if self.hdec_due() {
            self.irq &= !irq::HDECREMENTER;
            let pc = self.pc;
            self.interrupt(vector::HDECREMENTER, pc, 0, true);
            return true;
        }
        if self.msr & msr::EE == 0 {
            return false;
        }
        let pc = self.pc;
        if self.irq & irq::EXTERNAL != 0 {
            // Level-triggered: the interrupt controller clears it.
            self.interrupt(vector::EXTERNAL, pc, 0, false);
            return true;
        }
        if self.irq & irq::DECREMENTER != 0 {
            self.irq &= !irq::DECREMENTER;
            self.interrupt(vector::DECREMENTER, pc, 0, false);
            return true;
        }
        false
    }

    /// Deliver an interrupt: save state, enter the handler at `vector`.
    pub fn interrupt(&mut self, vector: u64, ret: u64, reason: u64, hv: bool) {
        let saved = (self.msr & !srr1::REASON_MASK) | reason;
        if vector == vector::HDECREMENTER {
            self.sprs[spr::HSRR0 as usize] = ret;
            self.sprs[spr::HSRR1 as usize] = saved;
        } else {
            self.sprs[spr::SRR0 as usize] = ret;
            self.sprs[spr::SRR1 as usize] = saved;
        }
        let mut new = (self.msr & (msr::HV | msr::ME)) | msr::SF;
        // With LPCR[LPES1] clear, interrupts that would go to the OS go
        // to the hypervisor instead (HV set, HRMOR applies). The Xbox 360
        // hypervisor runs this way: it handles the kernel's TLB misses
        // and system calls, and reflects the rest.
        if hv || self.sprs[spr::LPCR as usize] & LPCR_LPES1 == 0 {
            new |= msr::HV;
        }
        if vector == vector::MACHINE_CHECK {
            new &= !msr::ME;
        }
        self.msr = new;
        self.reservation = None;
        self.context_sync();
        self.pc = vector;
    }

    // ---- address translation and memory -------------------------------

    /// Physical address instruction fetch would use for `pc`, if mapped.
    /// For tracers and debuggers; has no side effects.
    pub fn fetch_phys(&self, pc: u64) -> Option<u64> {
        self.translate_slow(pc, Access::Fetch).ok()
    }

    /// Physical address the next instruction is fetched from, through the
    /// translation cache. None if fetching it faults.
    #[inline]
    pub fn code_phys(&mut self) -> Option<u64> {
        self.translate(self.pc, Access::Fetch).ok()
    }

    /// Let recompiled code reach the page of `ea` directly, if it is mapped
    /// to memory.
    fn fast_fill(&mut self, bus: &mut dyn Bus, ea: u64, write: bool) {
        let Ok(pa) = self.translate(ea, Access::Read) else { return };
        let slot = (ea >> 12) as usize & (crate::state::FAST_SIZE - 1);
        let Some((host, writable)) = bus.ram_page(pa, write, slot) else { return };
        let page = ea & !0xFFF;
        let tag = page | self.fast_mode();
        let add = (host as u64).wrapping_sub(page);
        self.fast[slot] = crate::Fast { read: tag, write: if writable { tag } else { 0 }, add };
    }

    /// The physical address of a data access that is all in one page of
    /// plain memory, for recompiled code; its page then goes into `fast`.
    pub fn fast_access(&mut self, bus: &mut dyn Bus, ea: u64, size: usize, write: bool) -> Option<u64> {
        if Self::page_split(ea, size).is_some() {
            return None;
        }
        let pa = self.translate(ea, Access::Read).ok()?;
        bus.code_addr(pa)?;
        self.fast_fill(bus, ea, write);
        Some(pa)
    }

    fn load_reserved(&mut self, bus: &mut dyn Bus, ea: u64, size: usize) -> R<u64> {
        let pa = self.translate(self.ea(ea), Access::Read)?;
        let mark = bus.reserve(pa);
        let v = self.load(bus, ea, size, false)?;
        self.reservation = Some(pa & !127);
        self.reserved = (v, mark);
        Ok(v)
    }

    fn store_conditional(&mut self, bus: &mut dyn Bus, ea: u64, size: usize, v: u64) -> R<bool> {
        let pa = self.translate(self.ea(ea), Access::Write)?;
        let mut ok = self.reservation == Some(pa & !127);
        if ok && pa & (size as u64 - 1) == 0 {
            let (old, mark) = self.reserved;
            ok = bus.store_reserved(pa, &v.to_be_bytes()[8 - size..], old, mark).map_err(|f| self.bus_err(f))?;
        } else if ok {
            self.store(bus, ea, size, v)?;
        }
        self.reservation = None;
        Ok(ok)
    }

    /// The load of lwarx or ldarx for recompiled code. None if the
    /// interpreter has to do it, and nothing has changed then.
    pub fn try_load_reserved(&mut self, bus: &mut dyn Bus, ea: u64, size: usize) -> Option<u64> {
        self.load_reserved(bus, ea, size).ok()
    }

    /// The same for stwcx. and stdcx., with whether it stored.
    pub fn try_store_conditional(&mut self, bus: &mut dyn Bus, ea: u64, size: usize, v: u64) -> Option<bool> {
        self.store_conditional(bus, ea, size, v).ok()
    }

    /// The low bits of a [`crate::Fast`] tag in the current mode.
    pub fn fast_mode(&self) -> u64 {
        let dr = (self.msr & msr::DR != 0) as u64;
        let hv = (self.msr & msr::HV != 0) as u64;
        (dr | hv << 1 | (self.sf() as u64) << 2) << 1 | 1
    }

    /// Physical address a data load from `ea` would use, if mapped.
    pub fn data_phys(&self, ea: u64) -> Option<u64> {
        self.translate_slow(self.ea(ea), Access::Read).ok()
    }

    /// Translate through the per-thread cache (the ERAT): successful
    /// translations are remembered per 4 KB page until the MMU state
    /// changes (see [`Thread::mmu_changed`]).
    #[inline]
    fn translate(&mut self, ea: u64, access: Access) -> R<u64> {
        let fetch = matches!(access, Access::Fetch);
        let relocate = if fetch { self.msr & msr::IR != 0 } else { self.msr & msr::DR != 0 };
        let mode = (relocate as u64) | (((self.msr & msr::HV != 0) as u64) << 1) | ((self.sf() as u64) << 2);
        let page = ea >> 12;
        let tag = (page << 4) | (mode << 1) | 1;
        let idx = (page as usize) & (crate::state::ERAT_SIZE - 1);
        let e = if fetch { self.erat_i[idx] } else { self.erat_d[idx] };
        if e.tag == tag {
            return Ok(e.pa | (ea & 0xFFF));
        }
        let pa = self.translate_slow(ea, access)?;
        let ent = crate::state::Erat { tag, pa: pa & !0xFFF };
        if fetch {
            self.erat_i[idx] = ent;
        } else {
            self.erat_d[idx] = ent
        }
        Ok(pa)
    }

    fn translate_slow(&self, ea: u64, access: Access) -> R<u64> {
        let relocate = match access {
            Access::Fetch => self.msr & msr::IR != 0,
            Access::Read | Access::Write => self.msr & msr::DR != 0,
        };
        if relocate {
            let ea32 = if self.sf() { ea } else { ea & 0xFFFF_FFFF };
            let va = self.virt(ea32);
            if let Some(e) = self.tlb.iter().find(|e| va >= e.ea && va - e.ea < e.size) {
                return Ok(e.pa + (va - e.ea));
            }
            // TLB miss. Xenon reloads its TLB in software: the miss
            // becomes a storage interrupt whose handler loads the entry.
            return Err(match access {
                Access::Fetch => Exc::Interrupt { vector: vector::ISI, srr1: NO_TRANSLATION, hv: false },
                Access::Read => Exc::Dsi { dar: ea32, dsisr: NO_TRANSLATION },
                Access::Write => Exc::Dsi { dar: ea32, dsisr: NO_TRANSLATION | DSISR_STORE },
            });
        }
        // Real mode. In hypervisor state an EA with the top bit clear is
        // offset by HRMOR; the top bit set bypasses it. Outside hypervisor
        // state RMOR applies.
        let hrmor = match access {
            Access::Fetch => self.fetch_hrmor,
            _ => self.sprs[spr::HRMOR as usize],
        };
        let pa = if self.msr & msr::HV != 0 {
            if ea >> 63 != 0 {
                ea
            } else if let Some(e) = self.tlb.iter().find(|e| ea >= e.ea && ea - e.ea < e.size) {
                // Xenon's hypervisor real mode still honors TLB entries:
                // CB_B loads one for CD's page and branches to it with
                // translation off, and CD's first act is to invalidate
                // the entry CB_B itself ran under.
                e.pa + (ea - e.ea)
            } else {
                ea | hrmor
            }
        } else {
            ea | self.sprs[spr::RMOR as usize]
        };
        Ok(pa & 0x0FFF_FFFF_FFFF_FFFF)
    }

    fn bus_err(&self, f: crate::BusFault) -> Exc {
        Exc::Halt(Halt::Bus { pc: self.pc, fault: f })
    }

    fn fetch(&mut self, bus: &mut dyn Bus, pc: u64) -> R<u32> {
        let pa = self.translate(pc, Access::Fetch)?;
        bus.read_u32(pa).map_err(|f| self.bus_err(f))
    }

    /// Where an access of `len` bytes at `ea` crosses into a second page:
    /// the length of its first part.
    #[inline]
    fn page_split(ea: u64, len: usize) -> Option<usize> {
        let left = 0x1000 - (ea & 0xFFF) as usize;
        (len > left).then_some(left)
    }

    fn read_n(&mut self, bus: &mut dyn Bus, ea: u64, buf: &mut [u8]) -> R<()> {
        let ea = self.ea(ea);
        let pa = self.translate(ea, Access::Read)?;
        let Some(n) = Self::page_split(ea, buf.len()) else {
            return bus.read(pa, buf).map_err(|f| self.bus_err(f));
        };
        let pb = self.translate(self.ea(ea + n as u64), Access::Read)?;
        let (a, b) = buf.split_at_mut(n);
        bus.read(pa, a).and_then(|_| bus.read(pb, b)).map_err(|f| self.bus_err(f))
    }

    fn write_n(&mut self, bus: &mut dyn Bus, ea: u64, data: &[u8]) -> R<()> {
        let ea = self.ea(ea);
        let pa = self.translate(ea, Access::Write)?;
        let Some(n) = Self::page_split(ea, data.len()) else {
            return self.write_pa(bus, pa, data);
        };
        // Both pages must translate before either is written: a fault
        // restarts the whole store.
        let pb = self.translate(self.ea(ea + n as u64), Access::Write)?;
        self.write_pa(bus, pa, &data[..n])?;
        self.write_pa(bus, pb, &data[n..])
    }

    #[inline]
    fn write_pa(&mut self, bus: &mut dyn Bus, pa: u64, data: &[u8]) -> R<()> {
        bus.write(pa, data).map_err(|f| self.bus_err(f))
    }

    /// Load `size` bytes big-endian, zero- or sign-extended.
    fn load(&mut self, bus: &mut dyn Bus, ea: u64, size: usize, sign: bool) -> R<u64> {
        let mut b = [0u8; 8];
        self.read_n(bus, ea, &mut b[8 - size..])?;
        let v = u64::from_be_bytes(b);
        Ok(if sign {
            let sh = 64 - 8 * size as u32;
            (((v << sh) as i64) >> sh) as u64
        } else {
            v
        })
    }

    fn store(&mut self, bus: &mut dyn Bus, ea: u64, size: usize, v: u64) -> R<()> {
        let b = v.to_be_bytes();
        self.write_n(bus, ea, &b[8 - size..])
    }

    fn load_rev(&mut self, bus: &mut dyn Bus, ea: u64, size: usize) -> R<u64> {
        let mut b = [0u8; 8];
        self.read_n(bus, ea, &mut b[..size])?;
        Ok(u64::from_le_bytes(b))
    }

    fn store_rev(&mut self, bus: &mut dyn Bus, ea: u64, size: usize, v: u64) -> R<()> {
        let b = v.to_le_bytes();
        self.write_n(bus, ea, &b[..size])
    }

    // ---- helpers --------------------------------------------------------

    #[inline]
    fn ra0(&self, i: Insn) -> u64 {
        if i.ra() == 0 { 0 } else { self.gpr[i.ra()] }
    }

    /// Add with carry-in, returning (result, carry out, signed overflow)
    /// for the current mode's width.
    fn add3(&self, a: u64, b: u64, c: bool) -> (u64, bool, bool) {
        let r = a.wrapping_add(b).wrapping_add(c as u64);
        if self.sf() {
            let ca = (a as u128 + b as u128 + c as u128) >> 64 != 0;
            let ov = ((a ^ r) & (b ^ r)) >> 63 != 0;
            (r, ca, ov)
        } else {
            let ca = ((a as u32 as u64) + (b as u32 as u64) + c as u64) >> 32 != 0;
            let (a, b, r32) = (a as u32, b as u32, r as u32);
            let ov = ((a ^ r32) & (b ^ r32)) >> 31 != 0;
            (r, ca, ov)
        }
    }

    fn set_ov(&mut self, i: Insn, ov: bool) {
        if i.oe() {
            self.xer.ov = ov;
            self.xer.so |= ov;
        }
    }

    fn priv_check(&self) -> R<()> {
        if self.msr & msr::PR != 0 { Err(program(srr1::PRIVILEGED)) } else { Ok(()) }
    }

    fn fp_check(&self) -> R<()> {
        if self.msr & msr::FP == 0 { Err(Exc::Interrupt { vector: vector::FP_UNAVAILABLE, srr1: 0, hv: false }) } else { Ok(()) }
    }

    fn trap_cond(to: u32, a: i64, b: i64) -> bool {
        (to & 0x10 != 0 && a < b)
            || (to & 0x08 != 0 && a > b)
            || (to & 0x04 != 0 && a == b)
            || (to & 0x02 != 0 && (a as u64) < (b as u64))
            || (to & 0x01 != 0 && (a as u64) > (b as u64))
    }

    fn unimpl(&self, pc: u64, i: Insn, what: &str) -> Exc {
        Exc::Halt(Halt::Unimplemented { pc, insn: i.0, what: what.to_string() })
    }

    // ---- SPRs -----------------------------------------------------------

    fn mfspr(&mut self, n: u32) -> u64 {
        match n {
            spr::XER => self.xer.to_u64(),
            spr::LR => self.lr,
            spr::CTR => self.ctr,
            spr::TBL_RO | spr::TBL_WR => self.tb,
            spr::TBU_RO | spr::TBU_WR => self.tb >> 32,
            spr::SPRG3_RO => self.sprs[spr::SPRG3 as usize],
            spr::DEC | spr::HDEC => self.sprs[n as usize] as u32 as u64,
            spr::CTRLRD => self.sprs[spr::CTRLWR as usize],
            // The class of the page that missed last, and the way the refill
            // handler should replace, one-hot. The hypervisor only takes the
            // way, XeLL takes both. The four ways take turns, so a code page
            // and the data page it touches can always coexist in one class.
            spr::TLB_INDEX_HINT => {
                self.tlb_way = (self.tlb_way + 1) & 3;
                (self.tlb_class as u64) << 4 | 1 << self.tlb_way
            }
            _ => self.sprs[n as usize],
        }
    }

    fn mtspr(&mut self, n: u32, v: u64) {
        match n {
            spr::XER => self.xer = Xer::from_u64(v),
            spr::LR => self.lr = v,
            spr::CTR => self.ctr = v,
            spr::TBL_WR => {
                self.tb = (self.tb & !0xFFFF_FFFF) | (v & 0xFFFF_FFFF);
                self.event = Some(Event::TimeBase(self.tb));
            }
            spr::TBU_WR => {
                self.tb = (self.tb & 0xFFFF_FFFF) | (v << 32);
                self.event = Some(Event::TimeBase(self.tb));
            }
            spr::CTRLWR => {
                // Only the thread-enable bits are writable; the machine
                // starts or suspends threads and keeps them up to date.
                self.event = Some(Event::Ctrl(v));
            }
            spr::RMOR => {
                self.sprs[n as usize] = v;
                self.mmu_changed();
            }
            spr::HRMOR | spr::LPCR => {
                // Data translation sees these at once; instruction fetch
                // picks HRMOR up at the next context synchronization.
                self.sprs[n as usize] = v;
                self.erat_d_flush();
            }
            spr::TSCR => {
                self.sprs[n as usize] = v;
                self.event = Some(Event::Tscr(v));
            }
            spr::PVR | spr::PIR => {} // read-only
            spr::TLB_VPN => {
                self.sprs[n as usize] = v;
                self.tlb_write(v);
            }
            _ => self.sprs[n as usize] = v,
        }
    }

    /// Drop the TLB entries that the RB of a tlbie or tlbiel names (from
    /// this or another thread): one page, or with both IS bits (0xC00) a
    /// whole congruence class. The hypervisor empties the TLB class by class.
    pub fn tlb_invalidate(&mut self, rb: u64) {
        let ea = rb & !0xFFF;
        let class = (rb & 0xC00 == 0xC00).then_some((rb >> 12 & 0xFF) as u16);
        if self.tlb.counts().nothing_for(rb) {
            return;
        }
        let mut out = Vec::new();
        self.tlb.retain(|e| {
            let gone = match class {
                Some(class) => e.slot.is_some_and(|s| s >> 4 == class),
                None => ea >= e.ea && ea - e.ea < e.size,
            };
            if gone {
                out.push((e.ea, e.size));
            }
            !gone
        });
        for (va, size) in out {
            self.erat_flush_range(va, size);
        }
    }

    /// Resume a suspended thread: a system reset interrupt at 0x100 in
    /// hypervisor real mode, returning to where it stopped. Registers
    /// other than SRR0/SRR1, MSR and PC survive.
    pub fn wake(&mut self) {
        self.mmu_changed();
        let pc = self.pc;
        self.interrupt(vector::SYSTEM_RESET, pc, 0, true);
        self.running = true;
    }

    /// Commit a software TLB load (a write to TLB_VPN), using the staged
    /// TLB_INDEX and TLB_RPN.
    ///
    /// Layout, as Xenon boot code uses it:
    /// - VPN: abbreviated virtual page in the PTE position (field >> 7 is
    ///   VA >> 23), L = 0x4 (large page), V = 0x1.
    /// - RPN: real page, attributes in the low 12 bits, and LP = 0x1000
    ///   picking the large page size: set = 16 MB, clear = 64 KB.
    /// - INDEX: congruence class in bits 4..12 and VA bits 20..23 at bit 45.
    ///
    /// The class is VA bits 12..20 of a 4 KB page and VA bits 16..24 of a
    /// 64 KB page, its high nibble hashed with VA bits 24..28: the hypervisor's
    /// refill computes it so for both. A 64 KB page therefore needs nothing
    /// from bit 45 on, and XeLL's refill leaves that zero.
    fn tlb_write(&mut self, vpn: u64) {
        if vpn & 1 == 0 {
            return;
        }
        let rpn = self.sprs[spr::TLB_RPN as usize];
        let index = self.sprs[spr::TLB_INDEX as usize];
        let size: u64 = match (vpn & 0x4 != 0, rpn & 0x1000 != 0) {
            (true, true) => 0x100_0000,
            (true, false) => 0x1_0000,
            (false, _) => 0x1000,
        };
        let class = (index >> 4) & 0xFF;
        let lvpn = (index >> 45) & 0x7;
        let hi = (((vpn >> 7) as u128) << 23) as u64;
        let page = class ^ class_hash(hi);
        let low = match size {
            0x1_0000 => page << 16,
            0x1000 => (lvpn << 20) | (page << 12),
            _ => 0,
        };
        let ea = (hi | low) & !(size - 1);
        let pa = rpn & !(size - 1) & 0x0FFF_FFFF_FFFF_FFFF;
        let slot = Some((index & 0xFFF) as u16);
        let mut out = Vec::new();
        self.tlb.retain(|e| {
            let gone = e.slot == slot || (ea < e.ea + e.size && e.ea < ea + size);
            if gone {
                out.push((e.ea, e.size));
            }
            !gone
        });
        self.tlb.push(crate::TlbEntry { ea, size, pa, slot });
        // The new range too: it shadows real-mode translations.
        out.push((ea, size));
        for (va, size) in out {
            self.erat_flush_range(va, size);
        }
    }

    /// The congruence class of the page `ea` is in. Large pages count as 64 KB.
    fn class_of(&self, ea: u64) -> u8 {
        let large = self.slb.iter().any(|s| s.esid == ea >> 28 && s.flags & SLB_LARGE != 0);
        let va = self.virt(ea);
        ((va >> if large { 16 } else { 12 }) ^ class_hash(va)) as u8
    }

    /// Effective to virtual address through the SLB (identity when no
    /// entry covers the segment).
    fn virt(&self, ea: u64) -> u64 {
        match self.slb.iter().find(|s| s.esid == ea >> 28) {
            Some(s) => (s.vsid << 28) | (ea & 0x0FFF_FFFF),
            None => ea,
        }
    }

    // ---- execute ----------------------------------------------------------

    /// Execute `i` at `pc`, returning the next pc.
    fn execute(&mut self, bus: &mut dyn Bus, pc: u64, i: Insn) -> R<u64> {
        let next = self.ea(pc.wrapping_add(4));
        let (rt, ra, rb) = (i.rt(), i.ra(), i.rb());
        match i.opcd() {
            2 => {
                // tdi
                if Self::trap_cond(i.rt() as u32, self.gpr[ra] as i64, i.simm()) {
                    return Err(program(srr1::TRAP));
                }
            }
            3 => {
                // twi
                if Self::trap_cond(i.rt() as u32, self.gpr[ra] as i32 as i64, i.simm() as i32 as i64) {
                    return Err(program(srr1::TRAP));
                }
            }
            7 => self.gpr[rt] = (self.gpr[ra] as i64).wrapping_mul(i.simm()) as u64, // mulli
            8 => {
                // subfic
                let (r, ca, _) = self.add3(!self.gpr[ra], i.simm() as u64, true);
                self.gpr[rt] = r;
                self.xer.ca = ca;
            }
            10 => {
                // cmpli
                let (a, b) = if i.cmp_l() { (self.gpr[ra], i.uimm()) } else { (self.gpr[ra] as u32 as u64, i.uimm()) };
                self.set_cr_cmp_unsigned(i.crfd(), a, b);
            }
            11 => {
                // cmpi
                let a = if i.cmp_l() { self.gpr[ra] as i64 } else { self.gpr[ra] as i32 as i64 };
                self.set_cr_cmp_signed(i.crfd(), a, i.simm());
            }
            12 | 13 => {
                // addic, addic.
                let (r, ca, _) = self.add3(self.gpr[ra], i.simm() as u64, false);
                self.gpr[rt] = r;
                self.xer.ca = ca;
                if i.opcd() == 13 {
                    self.record(r);
                }
            }
            14 => self.gpr[rt] = self.ra0(i).wrapping_add(i.simm() as u64), // addi
            15 => self.gpr[rt] = self.ra0(i).wrapping_add((i.simm() << 16) as u64), // addis
            16 => return Ok(self.branch_cond(pc, next, i, None)),
            17 => {
                // sc; LEV=1 is a hypervisor call.
                let lev = (i.0 >> 5) & 0x7F;
                return Err(Exc::Interrupt { vector: vector::SYSCALL, srr1: 0, hv: lev == 1 });
            }
            18 => {
                // b
                let target = if i.aa() { i.li() as u64 } else { pc.wrapping_add(i.li() as u64) };
                if i.lk() {
                    self.lr = next;
                }
                return Ok(self.ea(target));
            }
            19 => return self.op19(pc, next, i),
            20 => {
                // rlwimi
                let m = mask64(i.mb5() + 32, i.me5() + 32);
                let r = rotl32(self.gpr[rt], i.sh5());
                self.gpr[ra] = (r & m) | (self.gpr[ra] & !m);
                if i.rc() {
                    self.record(self.gpr[ra]);
                }
            }
            21 => {
                // rlwinm
                let m = mask64(i.mb5() + 32, i.me5() + 32);
                self.gpr[ra] = rotl32(self.gpr[rt], i.sh5()) & m;
                if i.rc() {
                    self.record(self.gpr[ra]);
                }
            }
            23 => {
                // rlwnm
                let m = mask64(i.mb5() + 32, i.me5() + 32);
                self.gpr[ra] = rotl32(self.gpr[rt], (self.gpr[rb] & 31) as u32) & m;
                if i.rc() {
                    self.record(self.gpr[ra]);
                }
            }
            24 => self.gpr[ra] = self.gpr[rt] | i.uimm(),         // ori
            25 => self.gpr[ra] = self.gpr[rt] | (i.uimm() << 16), // oris
            26 => self.gpr[ra] = self.gpr[rt] ^ i.uimm(),         // xori
            27 => self.gpr[ra] = self.gpr[rt] ^ (i.uimm() << 16), // xoris
            28 => {
                // andi.
                self.gpr[ra] = self.gpr[rt] & i.uimm();
                self.record(self.gpr[ra]);
            }
            29 => {
                // andis.
                self.gpr[ra] = self.gpr[rt] & (i.uimm() << 16);
                self.record(self.gpr[ra]);
            }
            30 => self.op30(pc, i)?,
            31 => return self.op31(bus, pc, next, i),
            // D-form loads and stores.
            32..=45 => {
                let op = i.opcd();
                let update = op & 1 == 1;
                if update && (ra == 0 || (op < 36 || (40..44).contains(&op)) && ra == rt) {
                    return Err(program(srr1::ILLEGAL));
                }
                let ea = self.ra0(i).wrapping_add(i.simm() as u64);
                match op & !1 {
                    32 => self.gpr[rt] = self.load(bus, ea, 4, false)?,
                    34 => self.gpr[rt] = self.load(bus, ea, 1, false)?,
                    36 => self.store(bus, ea, 4, self.gpr[rt])?,
                    38 => self.store(bus, ea, 1, self.gpr[rt])?,
                    40 => self.gpr[rt] = self.load(bus, ea, 2, false)?,
                    42 => self.gpr[rt] = self.load(bus, ea, 2, true)?,
                    44 => self.store(bus, ea, 2, self.gpr[rt])?,
                    _ => unreachable!(),
                }
                if update {
                    self.gpr[ra] = ea;
                }
            }
            46 => {
                // lmw
                let mut ea = self.ra0(i).wrapping_add(i.simm() as u64);
                for r in rt..32 {
                    self.gpr[r] = self.load(bus, ea, 4, false)?;
                    ea = ea.wrapping_add(4);
                }
            }
            47 => {
                // stmw
                let mut ea = self.ra0(i).wrapping_add(i.simm() as u64);
                for r in rt..32 {
                    self.store(bus, ea, 4, self.gpr[r])?;
                    ea = ea.wrapping_add(4);
                }
            }
            48..=55 => {
                // lfs, lfsu, lfd, lfdu, stfs, stfsu, stfd, stfdu
                self.fp_check()?;
                let op = i.opcd();
                let update = op & 1 == 1;
                if update && ra == 0 {
                    return Err(program(srr1::ILLEGAL));
                }
                let ea = self.ra0(i).wrapping_add(i.simm() as u64);
                self.fp_mem(bus, op & !1, rt, ea)?;
                if update {
                    self.gpr[ra] = ea;
                }
            }
            58 => {
                // ld, ldu, lwa
                let ea = self.ra0(i).wrapping_add(i.ds() as u64);
                match i.0 & 3 {
                    0 => self.gpr[rt] = self.load(bus, ea, 8, false)?,
                    1 => {
                        if ra == 0 || ra == rt {
                            return Err(program(srr1::ILLEGAL));
                        }
                        self.gpr[rt] = self.load(bus, ea, 8, false)?;
                        self.gpr[ra] = ea;
                    }
                    2 => self.gpr[rt] = self.load(bus, ea, 4, true)?,
                    _ => return Err(program(srr1::ILLEGAL)),
                }
            }
            62 => {
                // std, stdu
                let ea = self.ra0(i).wrapping_add(i.ds() as u64);
                match i.0 & 3 {
                    0 => self.store(bus, ea, 8, self.gpr[rt])?,
                    1 => {
                        if ra == 0 {
                            return Err(program(srr1::ILLEGAL));
                        }
                        self.store(bus, ea, 8, self.gpr[rt])?;
                        self.gpr[ra] = ea;
                    }
                    _ => return Err(program(srr1::ILLEGAL)),
                }
            }
            4 => self.op4(bus, i)?,
            5 => self.op5(i)?,
            6 => self.op6(i)?,
            59 | 63 => self.op59_63(i)?,
            0 => {
                // The Xenon has no opcode 0; 0x00000000 is the classic
                // "ran into zeroed memory" signal, so report it as such.
                return Err(self.unimpl(pc, i, "opcode 0 (executing zeroed memory?)"));
            }
            _ => return Err(program(srr1::ILLEGAL)),
        }
        Ok(next)
    }

    /// Floating point loads/stores. `op` is the non-update primary opcode
    /// (48 lfs, 50 lfd, 52 stfs, 54 stfd) or an X-form alias.
    fn fp_mem(&mut self, bus: &mut dyn Bus, op: u32, frt: usize, ea: u64) -> R<()> {
        match op {
            48 => {
                let w = self.load(bus, ea, 4, false)? as u32;
                self.fpr[frt] = single_to_double(w);
            }
            50 => self.fpr[frt] = self.load(bus, ea, 8, false)?,
            52 => self.store(bus, ea, 4, double_to_single(self.fpr[frt]) as u64)?,
            54 => self.store(bus, ea, 8, self.fpr[frt])?,
            _ => unreachable!(),
        }
        Ok(())
    }

    /// Conditional branch. `target` is None for bc (computed from BD),
    /// or the LR/CTR value for bclr/bcctr.
    fn branch_cond(&mut self, pc: u64, next: u64, i: Insn, target: Option<u64>) -> u64 {
        let bo = i.bo();
        if bo & 0x04 == 0 {
            self.ctr = self.ctr.wrapping_sub(1);
        }
        let ctr = if self.sf() { self.ctr } else { self.ctr & 0xFFFF_FFFF };
        let ctr_ok = bo & 0x04 != 0 || ((ctr != 0) != (bo & 0x02 != 0));
        let cond_ok = bo & 0x10 != 0 || (self.cr_bit(i.bi()) == (bo & 0x08 != 0));
        let target = match target {
            Some(t) => t & !3,
            None => {
                if i.aa() {
                    i.bd() as u64
                } else {
                    pc.wrapping_add(i.bd() as u64)
                }
            }
        };
        if i.lk() {
            self.lr = next;
        }
        if ctr_ok && cond_ok { self.ea(target) } else { next }
    }

    fn op19(&mut self, pc: u64, next: u64, i: Insn) -> R<u64> {
        let (bt, ba, bb) = (i.rt() as u32, i.ra() as u32, i.rb() as u32);
        let cr_op = |t: &mut Thread, f: fn(bool, bool) -> bool| {
            let v = f(t.cr_bit(ba), t.cr_bit(bb));
            t.set_cr_bit(bt, v);
        };
        match i.xo10() {
            0 => {
                // mcrf
                let v = self.cr_field(i.crfs());
                self.set_cr_field(i.crfd(), v);
            }
            16 => {
                // bclr
                let lr = self.lr;
                return Ok(self.branch_cond(pc, next, i, Some(lr)));
            }
            528 => {
                // bcctr (BO must not decrement CTR)
                if i.bo() & 0x04 == 0 {
                    return Err(program(srr1::ILLEGAL));
                }
                let ctr = self.ctr;
                return Ok(self.branch_cond(pc, next, i, Some(ctr)));
            }
            18 => {
                // rfid
                self.priv_check()?;
                let srr1 = self.sprs[spr::SRR1 as usize];
                let hv = self.msr & msr::HV & srr1;
                self.msr = (srr1 & !msr::HV) | hv;
                self.reservation = None;
                self.context_sync();
                return Ok(self.ea(self.sprs[spr::SRR0 as usize] & !3));
            }
            274 => {
                // hrfid
                if self.msr & msr::HV == 0 || self.msr & msr::PR != 0 {
                    return Err(program(srr1::PRIVILEGED));
                }
                self.msr = self.sprs[spr::HSRR1 as usize];
                self.reservation = None;
                self.context_sync();
                return Ok(self.ea(self.sprs[spr::HSRR0 as usize] & !3));
            }
            150 => self.context_sync(),          // isync
            257 => cr_op(self, |a, b| a & b),    // crand
            449 => cr_op(self, |a, b| a | b),    // cror
            193 => cr_op(self, |a, b| a ^ b),    // crxor
            225 => cr_op(self, |a, b| !(a & b)), // crnand
            33 => cr_op(self, |a, b| !(a | b)),  // crnor
            289 => cr_op(self, |a, b| a == b),   // creqv
            129 => cr_op(self, |a, b| a & !b),   // crandc
            417 => cr_op(self, |a, b| a | !b),   // crorc
            _ => return Err(program(srr1::ILLEGAL)),
        }
        Ok(next)
    }

    fn op30(&mut self, pc: u64, i: Insn) -> R<()> {
        let (rs, ra) = (i.rt(), i.ra());
        let s = self.gpr[rs];
        let mb = i.mb6();
        let r = match (i.0 >> 2) & 7 {
            0 => s.rotate_left(i.sh6()) & mask64(mb, 63),           // rldicl
            1 => s.rotate_left(i.sh6()) & mask64(0, mb),            // rldicr (mb field holds me)
            2 => s.rotate_left(i.sh6()) & mask64(mb, 63 - i.sh6()), // rldic
            3 => {
                // rldimi
                let m = mask64(mb, 63 - i.sh6());
                (s.rotate_left(i.sh6()) & m) | (self.gpr[ra] & !m)
            }
            4 => {
                let n = (self.gpr[i.rb()] & 63) as u32;
                match (i.0 >> 1) & 0xF {
                    8 => s.rotate_left(n) & mask64(mb, 63), // rldcl
                    9 => s.rotate_left(n) & mask64(0, mb),  // rldcr
                    _ => return Err(self.unimpl(pc, i, "opcode 30 MDS form")),
                }
            }
            _ => return Err(program(srr1::ILLEGAL)),
        };
        self.gpr[ra] = r;
        if i.rc() {
            self.record(r);
        }
        Ok(())
    }

    fn op31(&mut self, bus: &mut dyn Bus, pc: u64, next: u64, i: Insn) -> R<u64> {
        let (rt, ra, rb) = (i.rt(), i.ra(), i.rb());
        let x = i.xo10();
        if XO_ARITH.contains(&(x & 0x1FF)) {
            self.xo_arith(i, x & 0x1FF);
            return Ok(next);
        }
        let ea_x = self.ra0(i).wrapping_add(self.gpr[rb]);
        let ea_ux = self.gpr[ra].wrapping_add(self.gpr[rb]);
        // Loads/stores with update require RA != 0 (and RA != RT for loads).
        let check_update = |load: bool| -> R<()> { if ra == 0 || (load && ra == rt) { Err(program(srr1::ILLEGAL)) } else { Ok(()) } };
        match x {
            0 => {
                // cmp
                let (a, b) = if i.cmp_l() {
                    (self.gpr[ra] as i64, self.gpr[rb] as i64)
                } else {
                    (self.gpr[ra] as i32 as i64, self.gpr[rb] as i32 as i64)
                };
                self.set_cr_cmp_signed(i.crfd(), a, b);
            }
            32 => {
                // cmpl
                let (a, b) =
                    if i.cmp_l() { (self.gpr[ra], self.gpr[rb]) } else { (self.gpr[ra] as u32 as u64, self.gpr[rb] as u32 as u64) };
                self.set_cr_cmp_unsigned(i.crfd(), a, b);
            }
            4 => {
                // tw
                if Self::trap_cond(rt as u32, self.gpr[ra] as i32 as i64, self.gpr[rb] as i32 as i64) {
                    return Err(program(srr1::TRAP));
                }
            }
            68 => {
                // td
                if Self::trap_cond(rt as u32, self.gpr[ra] as i64, self.gpr[rb] as i64) {
                    return Err(program(srr1::TRAP));
                }
            }
            // ---- logical / shift / count
            28 | 60 | 124 | 284 | 316 | 412 | 444 | 476 | 24 | 27 | 536 | 539 | 792 | 794 | 824 | 826 | 827 | 26 | 58 | 922 | 954 | 986 => {
                let s = self.gpr[rt];
                let b = self.gpr[rb];
                let r = match x {
                    28 => s & b,     // and
                    60 => s & !b,    // andc
                    124 => !(s | b), // nor
                    284 => !(s ^ b), // eqv
                    316 => s ^ b,    // xor
                    412 => s | !b,   // orc
                    444 => {
                        // or (mr). `or 1,1,1` and `or 31,31,31` lower the
                        // thread's priority: a spin-wait hint.
                        if rt == ra && ra == rb && (rt == 1 || rt == 31) {
                            self.yield_hint = true;
                        }
                        s | b
                    }
                    476 => !(s & b), // nand
                    24 => {
                        // slw
                        let n = b & 0x3F;
                        if n > 31 { 0 } else { ((s as u32 as u64) << n) & 0xFFFF_FFFF }
                    }
                    536 => {
                        // srw
                        let n = b & 0x3F;
                        if n > 31 { 0 } else { (s as u32 as u64) >> n }
                    }
                    27 => {
                        // sld
                        let n = b & 0x7F;
                        if n > 63 { 0 } else { s << n }
                    }
                    539 => {
                        // srd
                        let n = b & 0x7F;
                        if n > 63 { 0 } else { s >> n }
                    }
                    792 => {
                        // sraw
                        let n = (b & 0x3F) as u32;
                        let v = s as u32 as i32;
                        let (r, lost) =
                            if n > 31 { ((v >> 31) as i64, v != 0) } else { ((v >> n) as i64, n > 0 && (v as u32) << (32 - n) != 0) };
                        self.xer.ca = v < 0 && lost;
                        r as u64
                    }
                    824 => {
                        // srawi
                        let n = rb as u32;
                        let v = s as u32 as i32;
                        let lost = n > 0 && (v as u32) << (32 - n) != 0;
                        self.xer.ca = v < 0 && lost;
                        ((v >> n) as i64) as u64
                    }
                    794 => {
                        // srad
                        let n = (b & 0x7F) as u32;
                        let v = s as i64;
                        let (r, lost) = if n > 63 { (v >> 63, v != 0) } else { (v >> n, n > 0 && (v as u64) << (64 - n) != 0) };
                        self.xer.ca = v < 0 && lost;
                        r as u64
                    }
                    826 | 827 => {
                        // sradi
                        let n = i.sh6();
                        let v = s as i64;
                        let lost = n > 0 && (v as u64) << (64 - n) != 0;
                        self.xer.ca = v < 0 && lost;
                        (v >> n) as u64
                    }
                    26 => (s as u32).leading_zeros() as u64, // cntlzw
                    58 => s.leading_zeros() as u64,          // cntlzd
                    922 => s as i16 as i64 as u64,           // extsh
                    954 => s as i8 as i64 as u64,            // extsb
                    986 => s as i32 as i64 as u64,           // extsw
                    _ => unreachable!(),
                };
                self.gpr[ra] = r;
                if i.rc() {
                    self.record(r);
                }
            }
            // ---- CR / XER / MSR / SPR moves
            19 => {
                // mfcr / mfocrf
                self.gpr[rt] = self.cr as u64;
            }
            144 => {
                // mtcrf / mtocrf
                let fxm = i.fxm();
                let mut mask = 0u32;
                for f in 0..8 {
                    if fxm & (0x80 >> f) != 0 {
                        mask |= 0xF000_0000 >> (4 * f);
                    }
                }
                self.cr = (self.cr & !mask) | (self.gpr[rt] as u32 & mask);
            }
            512 => {
                // mcrxr
                let v = ((self.xer.so as u32) << 3) | ((self.xer.ov as u32) << 2) | ((self.xer.ca as u32) << 1);
                self.set_cr_field(i.crfd(), v);
                self.xer.so = false;
                self.xer.ov = false;
                self.xer.ca = false;
            }
            83 => {
                // mfmsr
                self.priv_check()?;
                self.gpr[rt] = self.msr;
            }
            146 => {
                // mtmsr: low 32 bits (or just EE/RI with L=1)
                self.priv_check()?;
                let v = self.gpr[rt];
                if (i.0 >> 16) & 1 != 0 {
                    let m = msr::EE | msr::RI;
                    self.msr = (self.msr & !m) | (v & m);
                } else {
                    self.msr = (self.msr & !0xFFFF_FFFF) | (v & 0xFFFF_FFFF);
                }
                return Ok(self.ea(next));
            }
            178 => {
                // mtmsrd
                self.priv_check()?;
                let v = self.gpr[rt];
                if (i.0 >> 16) & 1 != 0 {
                    let m = msr::EE | msr::RI;
                    self.msr = (self.msr & !m) | (v & m);
                } else {
                    // HV can only be cleared by mtmsrd, never set.
                    let hv = self.msr & msr::HV & v;
                    self.msr = (v & !msr::HV) | hv;
                }
                return Ok(self.ea(next));
            }
            339 => {
                // mfspr
                let n = i.spr();
                if n & 0x10 != 0 {
                    self.priv_check()?;
                }
                if is_clock(n) {
                    self.tick(bus.passed());
                }
                self.gpr[rt] = self.mfspr(n);
            }
            467 => {
                // mtspr
                let n = i.spr();
                if n & 0x10 != 0 {
                    self.priv_check()?;
                }
                if is_clock(n) {
                    self.tick(bus.passed());
                }
                self.mtspr(n, self.gpr[rt]);
            }
            371 => {
                // mftb
                self.tick(bus.passed());
                self.gpr[rt] = self.mfspr(i.spr());
            }
            // ---- indexed loads
            21 | 23 | 87 | 279 | 341 | 343 => {
                let (size, sign) = match x {
                    21 => (8, false),  // ldx
                    23 => (4, false),  // lwzx
                    87 => (1, false),  // lbzx
                    279 => (2, false), // lhzx
                    341 => (4, true),  // lwax
                    343 => (2, true),  // lhax
                    _ => unreachable!(),
                };
                self.gpr[rt] = self.load(bus, ea_x, size, sign)?;
            }
            53 | 55 | 119 | 311 | 373 | 375 => {
                check_update(true)?;
                let (size, sign) = match x {
                    53 => (8, false),  // ldux
                    55 => (4, false),  // lwzux
                    119 => (1, false), // lbzux
                    311 => (2, false), // lhzux
                    373 => (4, true),  // lwaux
                    375 => (2, true),  // lhaux
                    _ => unreachable!(),
                };
                self.gpr[rt] = self.load(bus, ea_ux, size, sign)?;
                self.gpr[ra] = ea_ux;
            }
            // ---- indexed stores
            149 | 151 | 215 | 407 => {
                let size = match x {
                    149 => 8, // stdx
                    151 => 4, // stwx
                    215 => 1, // stbx
                    407 => 2, // sthx
                    _ => unreachable!(),
                };
                self.store(bus, ea_x, size, self.gpr[rt])?;
            }
            181 | 183 | 247 | 439 => {
                check_update(false)?;
                let size = match x {
                    181 => 8, // stdux
                    183 => 4, // stwux
                    247 => 1, // stbux
                    439 => 2, // sthux
                    _ => unreachable!(),
                };
                self.store(bus, ea_ux, size, self.gpr[rt])?;
                self.gpr[ra] = ea_ux;
            }
            // ---- byte-reversed
            532 => self.gpr[rt] = self.load_rev(bus, ea_x, 8)?, // ldbrx
            534 => self.gpr[rt] = self.load_rev(bus, ea_x, 4)?, // lwbrx
            790 => self.gpr[rt] = self.load_rev(bus, ea_x, 2)?, // lhbrx
            660 => self.store_rev(bus, ea_x, 8, self.gpr[rt])?, // stdbrx
            662 => self.store_rev(bus, ea_x, 4, self.gpr[rt])?, // stwbrx
            918 => self.store_rev(bus, ea_x, 2, self.gpr[rt])?, // sthbrx
            // ---- strings: bytes packed into successive registers, r31
            // wrapping to r0
            597 | 533 | 725 | 661 => {
                let (ea, n) =
                    if matches!(x, 597 | 725) { (self.ra0(i), if rb == 0 { 32 } else { rb }) } else { (ea_x, self.xer.bc as usize) };
                let mut b = [0u8; 128];
                if matches!(x, 597 | 533) {
                    self.read_n(bus, ea, &mut b[..n])?;
                    for (k, w) in b[..n.next_multiple_of(4)].chunks(4).enumerate() {
                        self.gpr[(rt + k) & 31] = u32::from_be_bytes(w.try_into().unwrap()) as u64;
                    }
                } else {
                    for (k, w) in b[..n.next_multiple_of(4)].chunks_mut(4).enumerate() {
                        w.copy_from_slice(&(self.gpr[(rt + k) & 31] as u32).to_be_bytes());
                    }
                    self.write_n(bus, ea, &b[..n])?;
                }
            }
            // ---- reservations
            20 | 84 => {
                // lwarx / ldarx
                self.gpr[rt] = self.load_reserved(bus, ea_x, if x == 20 { 4 } else { 8 })?;
            }
            150 | 214 => {
                // stwcx. / stdcx.
                let ok = self.store_conditional(bus, ea_x, if x == 150 { 4 } else { 8 }, self.gpr[rt])?;
                self.set_cr_field(0, ((ok as u32) << 1) | self.xer.so as u32);
            }
            // ---- FP indexed loads/stores
            535 | 567 | 599 | 631 | 663 | 695 | 727 | 759 => {
                self.fp_check()?;
                let update = matches!(x, 567 | 631 | 695 | 759);
                if update && ra == 0 {
                    return Err(program(srr1::ILLEGAL));
                }
                let op = match x {
                    535 | 567 => 48,
                    599 | 631 => 50,
                    663 | 695 => 52,
                    _ => 54,
                };
                let ea = if update { ea_ux } else { ea_x };
                self.fp_mem(bus, op, rt, ea)?;
                if update {
                    self.gpr[ra] = ea;
                }
            }
            983 => {
                // stfiwx
                self.fp_check()?;
                self.store(bus, ea_x, 4, self.fpr[rt] & 0xFFFF_FFFF)?;
            }
            // ---- cache and sync: no cache model yet, so these are no-ops
            // except dcbz which zeroes memory.
            598 if i.0 >> 21 & 3 != 1 => std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst), // sync
            54 | 86 | 246 | 278 | 598 | 854 => {} // dcbst dcbf dcbtst dcbt lwsync eieio
            982 => {
                // icbi
                if let Ok(pa) = self.translate(self.ea(ea_x), Access::Read) {
                    bus.code_changed(pa & !127);
                }
            }
            470 => self.priv_check()?, // dcbi
            1014 => {
                // dcbz and dcbz128 (RT = 1) both clear the 128-byte line:
                // Xenon has no 32-byte mode, and titles' plain dcbz loops
                // step by 128.
                self.write_n(bus, ea_x & !127, &[0; 128])?;
            }
            // ---- MMU management.
            306 | 274 => {
                // tlbie / tlbiel
                self.priv_check()?;
                let rb = self.gpr[rb];
                self.tlb_invalidate(rb);
                self.event = Some(if x == 306 { Event::Tlbie(rb) } else { Event::Tlbiel(rb) });
            }
            370 => {
                self.priv_check()?; // tlbia
                self.tlb.clear();
                self.mmu_changed();
            }
            402 => {
                // slbmte: RS = VSID and flags, RB = ESID | V (0x0800_0000) | slot.
                self.priv_check()?;
                let (rs, rbv) = (self.gpr[rt], self.gpr[rb]);
                let index = (rbv & 0xFFF) as u32;
                self.slb.retain(|s| s.index != index);
                if rbv & 0x0800_0000 != 0 {
                    let esid = rbv >> 28;
                    self.slb.retain(|s| s.esid != esid);
                    self.slb.push(crate::SlbEntry { index, esid, vsid: rs >> 12, flags: rs & 0xFFF });
                }
                self.mmu_changed();
            }
            434 => {
                // slbie: drop the entry for RB's segment.
                self.priv_check()?;
                let esid = self.gpr[rb] >> 28;
                self.slb.retain(|s| s.esid != esid);
                self.mmu_changed();
            }
            498 => {
                // slbia: keeps slot 0, as the architecture specifies.
                self.priv_check()?;
                self.slb.retain(|s| s.index == 0);
                self.mmu_changed();
            }
            851 | 915 => {
                // slbmfev / slbmfee: read back slot RB.
                self.priv_check()?;
                let index = (self.gpr[rb] & 0xFFF) as u32;
                let e = self.slb.iter().find(|s| s.index == index).copied();
                self.gpr[rt] = match (x, e) {
                    (851, Some(s)) => (s.vsid << 12) | s.flags,
                    (915, Some(s)) => (s.esid << 28) | 0x0800_0000 | index as u64,
                    _ => 0,
                };
            }
            566 => self.priv_check()?, // tlbsync
            _ => {
                if !self.op31_vmx(bus, x, rt, ea_x)? {
                    return Err(self.unimpl(pc, i, &format!("opcode 31 xo {x}")));
                }
            }
        }
        Ok(next)
    }

    fn xo_arith(&mut self, i: Insn, xo: u32) {
        let (rt, ra, rb) = (i.rt(), i.ra(), i.rb());
        let (a, b) = (self.gpr[ra], self.gpr[rb]);
        let mut ov = false;
        let r = match xo {
            266 => {
                let (r, _, o) = self.add3(a, b, false); // add
                ov = o;
                r
            }
            10 => {
                let (r, ca, o) = self.add3(a, b, false); // addc
                self.xer.ca = ca;
                ov = o;
                r
            }
            138 => {
                let (r, ca, o) = self.add3(a, b, self.xer.ca); // adde
                self.xer.ca = ca;
                ov = o;
                r
            }
            234 => {
                let (r, ca, o) = self.add3(a, u64::MAX, self.xer.ca); // addme
                self.xer.ca = ca;
                ov = o;
                r
            }
            202 => {
                let (r, ca, o) = self.add3(a, 0, self.xer.ca); // addze
                self.xer.ca = ca;
                ov = o;
                r
            }
            40 => {
                let (r, _, o) = self.add3(!a, b, true); // subf
                ov = o;
                r
            }
            8 => {
                let (r, ca, o) = self.add3(!a, b, true); // subfc
                self.xer.ca = ca;
                ov = o;
                r
            }
            136 => {
                let (r, ca, o) = self.add3(!a, b, self.xer.ca); // subfe
                self.xer.ca = ca;
                ov = o;
                r
            }
            232 => {
                let (r, ca, o) = self.add3(!a, u64::MAX, self.xer.ca); // subfme
                self.xer.ca = ca;
                ov = o;
                r
            }
            200 => {
                let (r, ca, o) = self.add3(!a, 0, self.xer.ca); // subfze
                self.xer.ca = ca;
                ov = o;
                r
            }
            104 => {
                let (r, _, o) = self.add3(!a, 0, true); // neg
                ov = o;
                r
            }
            235 => {
                // mullw
                let p = (a as i32 as i64) * (b as i32 as i64);
                ov = p != p as i32 as i64;
                p as u64
            }
            233 => {
                // mulld
                let (p, o) = (a as i64).overflowing_mul(b as i64);
                ov = o;
                p as u64
            }
            75 => (((a as i32 as i64) * (b as i32 as i64)) >> 32) as u64, // mulhw
            11 => ((a as u32 as u64) * (b as u32 as u64)) >> 32,          // mulhwu
            73 => (((a as i64 as i128) * (b as i64 as i128)) >> 64) as u64, // mulhd
            9 => (((a as u128) * (b as u128)) >> 64) as u64,              // mulhdu
            491 => {
                // divw (high word undefined; sign-extended here)
                let (n, d) = (a as i32, b as i32);
                if d == 0 || (n == i32::MIN && d == -1) {
                    ov = true;
                    0
                } else {
                    (n / d) as i64 as u64
                }
            }
            459 => {
                // divwu
                let (n, d) = (a as u32, b as u32);
                if d == 0 {
                    ov = true;
                    0
                } else {
                    (n / d) as u64
                }
            }
            489 => {
                // divd
                let (n, d) = (a as i64, b as i64);
                if d == 0 || (n == i64::MIN && d == -1) {
                    ov = true;
                    0
                } else {
                    (n / d) as u64
                }
            }
            457 => {
                // divdu
                if b == 0 {
                    ov = true;
                    0
                } else {
                    a / b
                }
            }
            _ => unreachable!(),
        };
        self.gpr[rt] = r;
        self.set_ov(i, ov);
        if i.rc() {
            self.record(r);
        }
    }
}

fn program(reason: u64) -> Exc {
    Exc::Interrupt { vector: vector::PROGRAM, srr1: reason, hv: false }
}

/// rotl32 as PowerPC defines it for the rlw* family: rotate the low word and
/// replicate it into both halves.
#[inline]
fn rotl32(v: u64, n: u32) -> u64 {
    let r = (v as u32).rotate_left(n) as u64;
    r | (r << 32)
}

fn single_to_double(w: u32) -> u64 {
    // Bit-exact for all non-NaN values; NaN payloads are preserved by the
    // shift below rather than by float conversion (which may quiet them).
    let f = f32::from_bits(w);
    if f.is_nan() {
        let sign = (w as u64 >> 31) << 63;
        let frac = ((w & 0x7F_FFFF) as u64) << 29;
        sign | 0x7FF0_0000_0000_0000 | frac
    } else {
        (f as f64).to_bits()
    }
}

/// The conversion stfs makes: it moves bits and truncates, where frsp
/// would round.
fn double_to_single(d: u64) -> u32 {
    let sign = ((d >> 32) as u32) & 0x8000_0000;
    let exp = ((d >> 52) & 0x7FF) as u32;
    if (874..=896).contains(&exp) {
        // Too small for a normalized single: denormalize.
        let frac = (d & 0x000F_FFFF_FFFF_FFFF) | 1 << 52;
        sign | (frac >> (29 + 897 - exp)) as u32
    } else {
        ((d >> 32) as u32 & 0xC000_0000) | ((d >> 29) as u32 & 0x3FFF_FFFF)
    }
}

fn is_clock(n: u32) -> bool {
    matches!(n, spr::TBL_RO | spr::TBU_RO | spr::TBL_WR | spr::TBU_WR | spr::DEC | spr::HDEC)
}

/// What the high nibble of a TLB congruence class is mixed with.
fn class_hash(va: u64) -> u64 {
    (va >> 24 & 0xF) << 4
}
