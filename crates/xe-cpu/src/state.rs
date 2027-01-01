//! Architectural state of one Xenon hardware thread.

use xe_state::state;

use crate::Tlb;

/// MSR bits (64-bit register, PowerPC bit `n` is `1 << (63 - n)`).
pub mod msr {
    pub const SF: u64 = 1 << 63; // 64-bit mode
    pub const HV: u64 = 1 << 60; // hypervisor state
    pub const VMX: u64 = 1 << 25; // vector unit available (bit 38)
    pub const EE: u64 = 1 << 15; // external interrupts enabled
    pub const PR: u64 = 1 << 14; // problem (user) state
    pub const FP: u64 = 1 << 13; // floating point available
    pub const ME: u64 = 1 << 12; // machine check enabled
    pub const FE0: u64 = 1 << 11;
    pub const SE: u64 = 1 << 10; // single step
    pub const BE: u64 = 1 << 9; // branch trace
    pub const FE1: u64 = 1 << 8;
    pub const IR: u64 = 1 << 5; // instruction relocation
    pub const DR: u64 = 1 << 4; // data relocation
    pub const RI: u64 = 1 << 1; // recoverable interrupt
    pub const LE: u64 = 1 << 0; // little-endian (unused on the 360)
}

/// SPR numbers the interpreter treats specially.
pub mod spr {
    pub const XER: u32 = 1;
    pub const LR: u32 = 8;
    pub const CTR: u32 = 9;
    pub const DSISR: u32 = 18;
    pub const DAR: u32 = 19;
    pub const DEC: u32 = 22;
    pub const SDR1: u32 = 25;
    pub const SRR0: u32 = 26;
    pub const SRR1: u32 = 27;
    pub const CTRLRD: u32 = 136;
    pub const CTRLWR: u32 = 152;
    pub const VRSAVE: u32 = 256;
    pub const SPRG3_RO: u32 = 259;
    pub const TBL_RO: u32 = 268;
    pub const TBU_RO: u32 = 269;
    pub const SPRG0: u32 = 272;
    pub const SPRG1: u32 = 273;
    pub const SPRG2: u32 = 274;
    pub const SPRG3: u32 = 275;
    pub const TBL_WR: u32 = 284;
    pub const TBU_WR: u32 = 285;
    /// Thread switch control (shared by a core's two threads): WEXT /
    /// WDEC0 / WDEC1 pick which events wake a suspended thread.
    pub const TSCR: u32 = 921;
    pub const TTR: u32 = 922;
    pub const PVR: u32 = 287;
    pub const HSPRG0: u32 = 304;
    pub const HSPRG1: u32 = 305;
    pub const HDEC: u32 = 310;
    pub const RMOR: u32 = 312;
    pub const HRMOR: u32 = 313;
    pub const HSRR0: u32 = 314;
    pub const HSRR1: u32 = 315;
    pub const LPCR: u32 = 318;
    pub const LPIDR: u32 = 319;
    /// Software TLB load registers (the Cell PPE layout, which Xenon
    /// shares): pick a slot with the index, stage the real page in RPN,
    /// and writing VPN commits the entry.
    pub const TLB_INDEX_HINT: u32 = 946;
    pub const TLB_INDEX: u32 = 947;
    pub const TLB_VPN: u32 = 948;
    pub const TLB_RPN: u32 = 949;
    pub const HID0: u32 = 1008;
    pub const HID1: u32 = 1009;
    pub const HID4: u32 = 1012;
    pub const DABR: u32 = 1013;
    pub const HID5: u32 = 1014;
    pub const HID6: u32 = 1017;
    pub const PIR: u32 = 1023;
}

/// XER split into its meaningful parts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Xer {
    pub so: bool,
    pub ov: bool,
    pub ca: bool,
    /// Byte count for lswx/stswx (bits 57-63).
    pub bc: u8,
}

impl Xer {
    pub fn to_u64(self) -> u64 {
        ((self.so as u64) << 31) | ((self.ov as u64) << 30) | ((self.ca as u64) << 29) | self.bc as u64
    }
    pub fn from_u64(v: u64) -> Self {
        Xer { so: v >> 31 & 1 != 0, ov: v >> 30 & 1 != 0, ca: v >> 29 & 1 != 0, bc: (v & 0x7F) as u8 }
    }
}

/// One hardware thread. Recompiled code reaches the first 256 bytes with
/// the shortest instructions, so what it uses most comes first.
#[derive(Clone)]
#[repr(C)]
pub struct Thread {
    pub lr: u64,
    pub ctr: u64,
    /// Address of the next instruction to execute.
    pub pc: u64,
    /// Host addresses of RAM pages for recompiled code. Not part of the
    /// thread's state: refilled on demand, dropped with the translations.
    pub fast: Box<[Fast; FAST_SIZE]>,
    /// Where recompiled code goes on without returning. An entry counts
    /// until the translation of its page may have changed.
    pub chain: Box<[Chain; CHAIN_SIZE]>,
    pub cr: u32,
    pub fpscr: u32,
    pub xer: Xer,
    pub gpr: [u64; 32],
    /// Floating point registers, as raw IEEE double bits.
    pub fpr: [u64; 32],
    /// VMX128 has 128 vector registers.
    pub vr: [u128; 128],
    pub vscr: u32,
    pub msr: u64,
    /// Every other SPR, indexed by SPR number.
    pub sprs: Box<[u64; 1024]>,
    /// Time base, counts in "ticks" the harness advances.
    pub tb: u64,
    /// Load-reserve address (real address, 128-byte granule) if held.
    pub reservation: Option<u64>,
    /// What was there then, and the mark [`crate::Bus::reserve`] gave.
    pub reserved: (u64, u64),
    /// Instructions retired, for traces and timing.
    pub icount: u64,
    /// Pending interrupt lines, see [`irq`].
    pub irq: u32,
    /// The software-loaded TLB. A miss raises a storage interrupt.
    pub tlb: Tlb,
    /// The way last offered for replacement (TLB_INDEX_HINT).
    pub tlb_way: u8,
    /// The congruence class of the last miss (TLB_INDEX_HINT).
    pub tlb_class: u8,
    /// Segment lookaside buffer: EA segment -> virtual segment.
    pub slb: Vec<SlbEntry>,
    /// HRMOR as instruction fetch sees it. Real hardware caches fetch
    /// translations (the I-ERAT), so an HRMOR write reaches instruction
    /// fetch only at the next context synchronization (isync, rfid,
    /// hrfid, interrupt). Boot code relies on this: it writes HRMOR and
    /// executes the following rfid from the old mapping.
    pub fetch_hrmor: u64,
    /// Translation caches for instruction fetch and data (see
    /// `translate`): EA page -> real page, per translation mode.
    pub erat_i: Box<[Erat; ERAT_SIZE]>,
    pub erat_d: Box<[Erat; ERAT_SIZE]>,
    /// The part of a valid [`Chain::tag`] above the mode, by the low bits of
    /// the page.
    pub chain_gen: [u64; ERAT_SIZE],
    /// Which of the recompiler's code the entries are about.
    pub chain_epoch: u64,
    /// False while the thread is suspended (never started, or it cleared
    /// its own CTRL[TE] bit). The machine does not schedule it.
    pub running: bool,
    /// A side effect of the last instruction that reaches beyond this
    /// thread (a CTRL, TSCR or time base write, or a broadcast TLB
    /// invalidate). The machine consumes it after each step.
    pub event: Option<Event>,
    /// Set by the priority-lowering no-ops (`or 1,1,1`, `or 31,31,31`)
    /// that spin-wait loops use; the scheduler ends the thread's slice.
    pub yield_hint: bool,
    /// The last instruction word fetched (0 if the fetch itself faulted).
    pub insn: u32,
}

/// Effects of one thread's instruction on its core or the whole chip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// mtspr CTRL: thread-enable bits for this core's two threads.
    Ctrl(u64),
    /// mtspr TSCR: shared by the core's two threads.
    Tscr(u64),
    /// mtspr TBL/TBU: the time base is chip-wide.
    TimeBase(u64),
    /// tlbie, with its RB: every core's TLB.
    Tlbie(u64),
    /// tlbiel, with its RB: this core's TLB, which its two threads share.
    Tlbiel(u64),
}

/// CTRL bits (the 32-bit Cell PPE layout Xenon shares).
pub mod ctrl {
    /// Thread enable for thread 0 / thread 1 of the core.
    pub const TE0: u64 = 0x0080_0000;
    pub const TE1: u64 = 0x0040_0000;
    /// Which thread is reading CTRL (CT field).
    pub const CT0: u64 = 0x8000_0000;
    pub const CT1: u64 = 0x4000_0000;
    pub const RUN: u64 = 0x1;
}

/// TSCR bits.
pub mod tscr {
    pub const WDEC0: u64 = 0x0040_0000;
    pub const WDEC1: u64 = 0x0020_0000;
    pub const WEXT: u64 = 0x0010_0000;
}

pub const ERAT_SIZE: usize = 512;
/// A multiple of ERAT_SIZE, so one page flush covers both.
pub const FAST_SIZE: usize = 2048;

/// A page that loads and stores may reach directly. The tags are ERAT tags
/// moved up to line up with an address: EA page << 12 | mode << 1 | valid.
#[derive(Debug, Clone, Copy, Default)]
#[repr(C, align(32))]
pub struct Fast {
    pub read: u64,
    pub write: u64,
    /// Host address minus effective address.
    pub add: u64,
}

pub const CHAIN_SIZE: usize = 1 << 14;

/// Where code goes in [`Thread::chain`] that runs at `pc`. Much of it runs
/// both with floating point or vectors enabled and without, by turns.
pub const fn chain_slot(pc: u64, mode: u8) -> usize {
    (pc >> 2) as usize & (CHAIN_SIZE - 1) ^ chain_part(mode)
}

/// What the mode adds to that.
pub const fn chain_part(mode: u8) -> usize {
    (mode as usize >> 5) << 12
}

/// Recompiled code for a program address.
#[derive(Debug, Clone, Copy, Default)]
#[repr(C, align(32))]
pub struct Chain {
    pub pc: u64,
    /// [`Thread::chain_gen`] | the mode the code is for.
    pub tag: u64,
    pub code: u64,
}

/// A cached translation: tag = EA page << 4 | mode << 1 | valid.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Erat {
    pub tag: u64,
    pub pa: u64,
}

/// One valid SLB slot: 256 MB effective segment `esid` (EA >> 28) maps
/// to virtual segment `vsid`; `flags` keeps Ks/Kp/N/L/C/LP as written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SlbEntry {
    pub index: u32,
    pub esid: u64,
    pub vsid: u64,
    pub flags: u64,
}

/// One translation: `size` bytes at virtual `ea` map to real `pa`. With
/// no SLB entry for a segment the virtual address is the effective
/// address, which is how harness windows (and real-mode lookups) use it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TlbEntry {
    pub ea: u64,
    pub size: u64,
    pub pa: u64,
    /// The hardware slot (class and way) software loaded this into.
    /// Loading a slot again evicts what it held.
    pub slot: Option<u16>,
}

impl TlbEntry {
    /// A mapping set up from outside, not held in a hardware slot.
    pub fn window(ea: u64, size: u64, pa: u64) -> Self {
        TlbEntry { ea, size, pa, slot: None }
    }
}

/// Interrupt lines a harness (or the decrementer) can raise.
pub mod irq {
    pub const EXTERNAL: u32 = 1 << 0;
    pub const DECREMENTER: u32 = 1 << 1;
    pub const HDECREMENTER: u32 = 1 << 2;
}

impl Default for Thread {
    fn default() -> Self {
        Self::new(0)
    }
}

impl Thread {
    /// A thread in its power-on state: hypervisor, real mode, 64-bit.
    pub fn new(pir: u64) -> Self {
        let mut t = Thread {
            gpr: [0; 32],
            fpr: [0; 32],
            vr: [0; 128],
            cr: 0,
            lr: 0,
            ctr: 0,
            xer: Xer::default(),
            fpscr: 0,
            // Non-Java mode (denormals flush to zero) out of reset.
            vscr: 0x1_0000,
            msr: msr::SF | msr::HV | msr::ME,
            pc: 0x100,
            sprs: Box::new([0; 1024]),
            tb: 0,
            reservation: None,
            reserved: (0, 0),
            icount: 0,
            irq: 0,
            tlb: Tlb::default(),
            tlb_way: 0,
            tlb_class: 0,
            slb: Vec::new(),
            fetch_hrmor: 0,
            erat_i: Box::new([Erat::default(); ERAT_SIZE]),
            erat_d: Box::new([Erat::default(); ERAT_SIZE]),
            fast: Box::new([Fast::default(); FAST_SIZE]),
            chain: vec![Chain::default(); CHAIN_SIZE].try_into().unwrap(),
            chain_gen: [0x100; ERAT_SIZE],
            chain_epoch: 0,
            running: true,
            event: None,
            yield_hint: false,
            insn: 0,
        };
        t.sprs[spr::PIR as usize] = pir;
        // The processor of a slim console, as the other devices here. System
        // updates look for its version and the graphics chip's in a table, and
        // refuse a pair that is not there (observed with 17559: 0x7108 with
        // 0x5841). The last two digits are assumed.
        t.sprs[spr::PVR as usize] = 0x0071_0800;
        t
    }

    /// Context synchronization: instruction fetch picks up the current HRMOR.
    pub fn context_sync(&mut self) {
        if self.fetch_hrmor != self.sprs[spr::HRMOR as usize] {
            self.fetch_hrmor = self.sprs[spr::HRMOR as usize];
            self.erat_i.fill(Erat::default());
            self.chain_flush();
        }
    }

    /// Forget cached translations. Call after changing the TLB, SLB,
    /// HRMOR, RMOR or LPCR from outside the interpreter.
    pub fn mmu_changed(&mut self) {
        self.erat_i.fill(Erat::default());
        self.chain_flush();
        self.erat_d_flush();
    }

    /// Make recompiled code return instead of going on to other code.
    pub fn chain_flush(&mut self) {
        for i in 0..ERAT_SIZE {
            self.chain_flush_page(i);
        }
    }

    /// The same for the pages whose low bits are `i`.
    #[inline]
    pub fn chain_flush_page(&mut self, i: usize) {
        self.chain_gen[i] += 0x100;
    }

    /// The tag of valid entries for the current pc.
    pub fn chain_tag(&self, mode: u8) -> u64 {
        self.chain_gen[(self.pc >> 12) as usize & (ERAT_SIZE - 1)] | mode as u64
    }

    pub fn erat_d_flush(&mut self) {
        self.erat_d.fill(Erat::default());
        self.fast.fill(Fast::default());
    }

    /// Forget cached translations for one virtual range. Segments are
    /// 256 MB, so virtual and effective addresses share the page bits the
    /// caches are indexed by.
    pub fn erat_flush_range(&mut self, va: u64, size: u64) {
        const SEGMENT: u64 = (1 << 28) - 1;
        let within = |ea: u64| (ea & SEGMENT).wrapping_sub(va & SEGMENT) & SEGMENT < size;
        let pages = (size >> 12) as usize;
        let first = if pages < ERAT_SIZE { (va >> 12) as usize } else { 0 };
        for i in (first..first + pages.min(ERAT_SIZE)).map(|p| p & (ERAT_SIZE - 1)) {
            if within(self.erat_i[i].tag >> 4 << 12) {
                self.erat_i[i] = Erat::default();
            }
            self.chain_flush_page(i);
            if within(self.erat_d[i].tag >> 4 << 12) {
                self.erat_d[i] = Erat::default();
            }
            for f in (i..FAST_SIZE).step_by(ERAT_SIZE) {
                if within(self.fast[f].read) || within(self.fast[f].write) {
                    self.fast[f] = Fast::default();
                }
            }
        }
    }

    #[inline]
    pub fn sf(&self) -> bool {
        self.msr & msr::SF != 0
    }

    /// Truncate an effective address to 32 bits outside 64-bit mode.
    #[inline]
    pub fn ea(&self, v: u64) -> u64 {
        if self.sf() { v } else { v & 0xFFFF_FFFF }
    }

    #[inline]
    pub fn cr_bit(&self, bit: u32) -> bool {
        (self.cr >> (31 - bit)) & 1 != 0
    }

    #[inline]
    pub fn set_cr_bit(&mut self, bit: u32, v: bool) {
        let m = 1u32 << (31 - bit);
        if v { self.cr |= m } else { self.cr &= !m }
    }

    #[inline]
    pub fn cr_field(&self, f: u32) -> u32 {
        (self.cr >> (28 - 4 * f)) & 0xF
    }

    #[inline]
    pub fn set_cr_field(&mut self, f: u32, v: u32) {
        let sh = 28 - 4 * f;
        self.cr = (self.cr & !(0xF << sh)) | ((v & 0xF) << sh);
    }

    /// Set CR field `f` from a signed comparison, plus SO.
    pub fn set_cr_cmp_signed(&mut self, f: u32, a: i64, b: i64) {
        let c = if a < b {
            8
        } else if a > b {
            4
        } else {
            2
        };
        self.set_cr_field(f, c | self.xer.so as u32);
    }

    pub fn set_cr_cmp_unsigned(&mut self, f: u32, a: u64, b: u64) {
        let c = if a < b {
            8
        } else if a > b {
            4
        } else {
            2
        };
        self.set_cr_field(f, c | self.xer.so as u32);
    }

    /// Record form (Rc=1) update of CR0 from a result.
    pub fn record(&mut self, v: u64) {
        let s = if self.sf() { v as i64 } else { v as u32 as i32 as i64 };
        self.set_cr_cmp_signed(0, s, 0);
    }

    pub fn reg_summary(&self) -> String {
        let mut s = String::new();
        for i in 0..32 {
            s += &format!("r{i:<2}={:016x}{}", self.gpr[i], if i % 4 == 3 { "\n" } else { "  " });
        }
        s += &format!(
            "pc={:016x} lr={:016x} ctr={:016x} cr={:08x} xer={:08x} msr={:016x}\n",
            self.pc,
            self.lr,
            self.ctr,
            self.cr,
            self.xer.to_u64(),
            self.msr
        );
        s
    }
}

state!(Xer { so, ov, ca, bc });
state!(Erat { tag, pa });
state!(SlbEntry { index, esid, vsid, flags });
state!(TlbEntry { ea, size, pa, slot });
state!(Thread {
    gpr, fpr, vr, cr, lr, ctr, xer, fpscr, vscr, msr, pc, sprs, tb, reservation, icount, irq, tlb, tlb_way, tlb_class, slb, fetch_hrmor,
    erat_i, erat_d, running, yield_hint, insn,
} skip { event, reserved, fast, chain, chain_gen, chain_epoch });
