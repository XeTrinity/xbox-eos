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
pub fn hle_1bl(m: &mut Machine, cb_decrypted: &[u8], entry: u32) -> Result<(), String> {
    if cb_decrypted.len() > soc::phys::SRAM_SIZE as usize {
        return Err(format!("CB is {:#x} bytes, larger than SRAM", cb_decrypted.len()));
    }
    m.soc.sram[..cb_decrypted.len()].copy_from_slice(cb_decrypted);
    let t = &mut m.cpu;
    t.msr = msr::SF | msr::HV | msr::ME;
    // EA top bit set bypasses HRMOR: run CB from the SRAM's physical address.
    t.pc = 0x8000_0000_0000_0000 | soc::phys::SRAM | entry as u64;
    Ok(())
}
