//! The Xbox 360 machine: the SoC's physical address map and devices, and a
//! boot harness that starts the NAND boot chain.
//!
//! Devices are added as the boot code asks for them. Any access to an
//! address no device claims stops the machine (in strict mode), so every
//! halt names the next piece of hardware to build.

pub mod fuses;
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
        Machine { cpu: Thread::new(0), soc, trace: VecDeque::new(), trace_len: 64 }
    }

    pub fn run(&mut self, max: u64, breakpoints: &[u64]) -> Stop {
        for _ in 0..max {
            let pc = self.cpu.pc;
            if breakpoints.contains(&pc) {
                return Stop::Breakpoint(pc);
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

    /// The physical address of an instruction fetch in real mode, for traces.
    fn ifetch_phys(&self, pc: u64) -> u64 {
        if self.cpu.msr & msr::IR != 0 {
            if let Some(e) = self.cpu.tlb.iter().find(|e| pc >= e.ea && pc - e.ea < e.size) {
                return e.pa + (pc - e.ea);
            }
        }
        if self.cpu.msr & msr::HV != 0 && pc >> 63 == 0 {
            (pc | self.cpu.sprs[xe_cpu::spr::HRMOR as usize]) & 0x0FFF_FFFF_FFFF_FFFF
        } else {
            pc & 0x0FFF_FFFF_FFFF_FFFF
        }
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
    // The ROM maps a 64 KB page at EA 0x0200_0000 onto SRAM and enters CB
    // there with instruction relocation on. Data accesses stay in real mode
    // (CB addresses its data and devices with absolute 0x8000_02xx... EAs).
    t.tlb.push(xe_cpu::TlbEntry { ea: CB_WINDOW, size: soc::phys::SRAM_SIZE, pa: soc::phys::SRAM });
    t.msr = msr::SF | msr::HV | msr::ME | msr::IR;
    t.pc = CB_WINDOW + (entry as u64 & 0xFFFF);
    t.gpr[27..31].copy_from_slice(&pad);
    t.gpr[31] = next_offset;
    Ok(())
}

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
