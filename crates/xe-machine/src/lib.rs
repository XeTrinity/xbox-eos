//! The Xbox 360 machine: the SoC's physical address map and devices, and a
//! boot harness that starts the NAND boot chain.
//!
//! Devices are added as the boot code asks for them. Any access to an
//! address no device claims stops the machine (in strict mode), so every
//! halt names the next piece of hardware to build.

pub mod fuses;
pub mod smc;
pub mod hle;
pub mod soc;

use std::collections::VecDeque;

use xe_cpu::{Halt, Thread, msr};

pub use soc::{Soc, phys};

/// One CPU thread wired to the SoC, plus a trace of recent instructions.
pub struct Machine {
    pub cpu: Thread,
    pub soc: Soc,
    /// The most recent (pc, instruction) pairs, for post-mortems.
    pub trace: VecDeque<(u64, u32)>,
    pub trace_len: usize,
    /// First arrival at each boot stage: (instruction count, stage).
    pub stages: Vec<(u64, Stage)>,
    /// The stage running now (sampled every 256 instructions).
    pub stage: Stage,
    cba_relocated: bool,
    /// High-level stand-ins for guest routines, see [`hle`].
    pub hooks: Vec<hle::Hook>,
    /// What the stand-ins did: (instruction count, description).
    pub hle_log: Vec<(u64, String)>,
}

/// Which piece of boot code is running, judged by where the CPU fetches
/// and its privilege.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    CbA,
    CbBSram,
    CbBCacheRam,
    Cd,
    Hypervisor,
    Kernel,
    Title,
    Rom,
    Other,
}

impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Stage::CbA => "CB_A (2BL) in SRAM",
            Stage::CbBSram => "CB_B in SRAM",
            Stage::CbBCacheRam => "CB_B in cache-as-RAM (hardware init)",
            Stage::Cd => "CD (4BL) loaded by CB_B",
            Stage::Hypervisor => "hypervisor",
            Stage::Kernel => "kernel",
            Stage::Title => "user mode (dashboard/title)",
            Stage::Rom => "boot ROM",
            Stage::Other => "elsewhere",
        }
    }

    /// Short label for timelines.
    pub fn short(self) -> &'static str {
        match self {
            Stage::CbA => "CB_A",
            Stage::CbBSram => "CB_B",
            Stage::CbBCacheRam => "CB_B init",
            Stage::Cd => "CD",
            Stage::Hypervisor => "HV",
            Stage::Kernel => "Kernel",
            Stage::Title => "Title",
            Stage::Rom => "ROM",
            Stage::Other => "?",
        }
    }

    /// Classify a physical fetch address under the given MSR.
    pub fn of(pa: u64, msr_bits: u64) -> Stage {
        use soc::phys;
        if (phys::SRAM..phys::SRAM + phys::SRAM_SIZE).contains(&pa)
            || (phys::SRAM_ALIAS..phys::SRAM_ALIAS + phys::SRAM_SIZE).contains(&pa)
        {
            // CB_A relocates itself to SRAM+0xC000; CB_B runs from the start.
            if pa & 0xFFFF >= 0xC000 { Stage::CbA } else { Stage::CbBSram }
        } else if (phys::CD_LOAD..phys::CD_LOAD + 0x1_0000).contains(&pa) {
            Stage::Cd
        } else if (phys::CACHE_RAM..phys::CACHE_RAM + phys::CACHE_RAM_SIZE).contains(&pa) {
            Stage::CbBCacheRam
        } else if (phys::ROM..phys::ROM + phys::ROM_SIZE).contains(&pa) {
            Stage::Rom
        } else if msr_bits & msr::HV != 0 && msr_bits & msr::PR == 0 {
            Stage::Hypervisor
        } else if msr_bits & msr::PR != 0 {
            Stage::Title
        } else if msr_bits & msr::IR != 0 {
            Stage::Kernel
        } else {
            Stage::Other
        }
    }
}

/// How a run ended.
#[derive(Debug)]
pub enum Stop {
    Halt(Halt),
    /// Ran the requested number of instructions.
    Limit,
    /// Reached a breakpoint address.
    Breakpoint(u64),
}

impl Machine {
    pub fn new(soc: Soc) -> Self {
        Machine {
            cpu: Thread::new(0),
            soc,
            trace: VecDeque::new(),
            trace_len: 64,
            stages: Vec::new(),
            stage: Stage::Other,
            cba_relocated: false,
            hooks: Vec::new(),
            hle_log: Vec::new(),
        }
    }

    pub fn run(&mut self, max: u64, breakpoints: &[u64]) -> Stop {
        for _ in 0..max {
            let pc = self.cpu.pc;
            if breakpoints.contains(&pc) {
                return Stop::Breakpoint(pc);
            }
            if !self.hooks.is_empty() && self.hooks.iter().any(|h| h.pc == pc) {
                hle::fire(self, pc);
                continue;
            }
            // Stage changes are rare; check on control transfers only.
            if self.cpu.icount & 0xFF == 0 || self.stages.is_empty() {
                self.note_stage();
            }
            if self.trace_len > 0 {
                let w = self.soc.peek_u32(self.ifetch_phys(pc)).unwrap_or(0);
                if self.trace.len() == self.trace_len {
                    self.trace.pop_front();
                }
                self.trace.push_back((pc, w));
            }
            if let Err(h) = self.cpu.step(&mut self.soc) {
                return Stop::Halt(h);
            }
            self.cpu.tick(1);
        }
        Stop::Limit
    }

    pub fn note_stage(&mut self) {
        let mut st = Stage::of(self.ifetch_phys(self.cpu.pc), self.cpu.msr);
        // CB_A starts low in SRAM and relocates itself to +0xC000; low
        // SRAM only means CB_B once CB_A has run from there.
        if st == Stage::CbA {
            self.cba_relocated = true;
        } else if st == Stage::CbBSram && !self.cba_relocated {
            st = Stage::CbA;
        }
        self.stage = st;
        // Kernel and hypervisor trade places constantly (TLB misses,
        // system calls), so only the first arrival at each stage is kept.
        if !self.stages.iter().any(|s| s.1 == st) {
            self.stages.push((self.cpu.icount, st));
        }
    }

    /// The physical address of an instruction fetch in real mode, for traces.
    pub fn ifetch_phys(&self, pc: u64) -> u64 {
        self.cpu.fetch_phys(pc).unwrap_or(pc & 0x0FFF_FFFF_FFFF_FFFF)
    }

    pub fn trace_dump(&self) -> String {
        self.trace
            .iter()
            .map(|&(pc, w)| format!("  {pc:016x}: {w:08x}  {}\n", xe_cpu::disasm::disasm(pc, w)))
            .collect()
    }
}

/// Stand in for the CPU boot ROM (1BL): put the decrypted first bootloader
/// in SRAM and start it the way the ROM would.
///
/// The real ROM also verifies CB's signature; this harness trusts the
/// user's own dump instead.
///
/// Observed contract (from CB_A 13181 on a Corona): CB is entered with r31
/// holding the NAND offset of the loader that follows it (CB's own offset
/// plus its size). CB checks it is 16-byte aligned and inside the flash.
/// The ROM also replaces the salt at header+0x10 with the derived RC4 key:
/// CB reads its own key from there to derive the next loader's key.
pub fn hle_1bl(
    m: &mut Machine,
    cb_decrypted: &[u8],
    cb_key: &[u8; 16],
    entry: u32,
    next_offset: u64,
) -> Result<(), String> {
    if cb_decrypted.len() > soc::phys::SRAM_SIZE as usize {
        return Err(format!("CB is {:#x} bytes, larger than SRAM", cb_decrypted.len()));
    }
    m.soc.sram[..cb_decrypted.len()].copy_from_slice(cb_decrypted);
    m.soc.sram[0x10..0x20].copy_from_slice(cb_key);
    // Registers r27-r30 come from the header pad at SRAM+0x20.
    let mut pad = [0u64; 4];
    for (i, p) in pad.iter_mut().enumerate() {
        *p = u64::from_be_bytes(m.soc.sram[0x20 + 8 * i..0x28 + 8 * i].try_into().unwrap());
    }
    let t = &mut m.cpu;
    // The ROM enters CB in hypervisor real mode with HRMOR at the SoC base,
    // at EA 0x0200_0000 + entry. EA | HRMOR = 0x200_0200_xxxx, where SRAM
    // is also visible (see phys::SRAM_ALIAS). CB_B later switches to its
    // cache-as-RAM copy the same way: HRMOR = 0x17A_0300_0000, EA
    // 0x0300_xxxx. Data accesses use absolute 0x8000_02xx... EAs.
    t.sprs[xe_cpu::spr::HRMOR as usize] = 0x200_0000_0000;
    t.msr = msr::SF | msr::HV | msr::ME;
    t.context_sync();
    t.pc = CB_WINDOW + (entry as u64 & 0xFFFF);
    t.gpr[27..31].copy_from_slice(&pad);
    t.gpr[31] = next_offset;
    Ok(())
}

/// Fill the parts of the boot ROM that later stages read.
///
/// CB_B reads a 32-bit offset at ROM+0xFC pointing at a data table, then
/// copies from that table into its boot-info block at SRAM+0xFD00:
/// - table+0x000, 0x110 bytes: the ROM's RSA-2048 public key structure.
///   Only filled when the user supplies it (`rom_pubkey`); otherwise
///   zero, and [`hle::trust_cd_signature_checks`] stands in for the checks
///   CD makes with it.
/// - table+0x148, 16 bytes: the ROM's key (the 1BL key).
/// - table+0x158, 5 halfwords: not identified yet; zero.
pub fn hle_rom(soc: &mut Soc, onebl_key: &[u8; 16], pubkey: Option<&[u8]>) {
    const TABLE: usize = ROM_TABLE_OFFSET as usize;
    soc.rom[0xFC..0x100].copy_from_slice(&ROM_TABLE_OFFSET.to_be_bytes());
    if let Some(k) = pubkey {
        soc.rom[TABLE..TABLE + k.len()].copy_from_slice(k);
    }
    soc.rom[TABLE + 0x148..TABLE + 0x158].copy_from_slice(onebl_key);
}

/// Where the synthetic ROM keeps its data table (must be 8-aligned and at
/// most 0x5E98, which CB_B checks).
pub const ROM_TABLE_OFFSET: u32 = 0x4000;

/// Effective address where the boot ROM (and each CB stage) maps SRAM for
/// the next stage's code.
pub const CB_WINDOW: u64 = 0x0200_0000;

/// Names for POST codes seen so far (from community reverse engineering of
/// the boot ROM and CB_A; meanings for later stages get added as observed).
pub fn post_name(code: u8) -> &'static str {
    match code {
        0x10 => "1BL entered",
        0xD0 => "CB_A entered",
        0xD1 => "CB_A: copy fuses",
        0xD2 => "CB_A: verify CB_B offset",
        0xD3 => "CB_A: copy CB_B header",
        0xD4 => "CB_A: verify CB_B header",
        0xD5 => "CB_A: copy CB_B",
        0xD6 => "CB_A: derive CB_B key",
        0xD7 => "CB_A: init RC4",
        0xD8 => "CB_A: decrypt CB_B",
        0xD9 => "CB_A: hash CB_B",
        0xDA => "CB_A: verify CB_B hash",
        0xDB => "CB_A: jump to CB_B",
        0xF0..=0xF3 => "CB_A panic",
        _ => "",
    }
}
