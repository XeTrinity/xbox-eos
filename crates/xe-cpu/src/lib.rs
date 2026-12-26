//! Xenon CPU core.
//!
//! The Xbox 360 CPU ("Xenon") is three PowerPC cores with two hardware
//! threads each, implementing 64-bit PowerPC (roughly Power ISA 2.02, close to
//! the Cell PPE) plus the VMX128 vector extension.
//!
//! This crate models one hardware thread ([`Thread`]) and executes it against
//! a [`Bus`]. Anything the interpreter does not implement stops execution
//! with a [`Halt`] that says exactly what was hit, so a boot attempt always
//! tells us what to build next.

#[rustfmt::skip]
pub mod asm;
pub mod bus;
pub mod disasm;
#[rustfmt::skip]
pub mod insn;
mod interp;
pub use interp::d3d;
pub mod state;
mod tlb;

pub use bus::{Bus, BusFault, FlatRam};
pub use insn::Insn;
pub use state::{Event, Fast, SlbEntry, Thread, TlbEntry, ctrl, irq, msr, spr, tscr};
pub use tlb::{Tlb, TlbIndex};

/// Why execution stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Halt {
    /// An instruction (or a mode of one) the interpreter does not handle yet.
    Unimplemented { pc: u64, insn: u32, what: String },
    /// A physical access to an address no device claimed.
    Bus { pc: u64, fault: BusFault },
    /// A feature of the machine (not an instruction) that is not modeled yet,
    /// e.g. virtual address translation before the MMU exists.
    Unsupported { pc: u64, what: String },
}

impl std::fmt::Display for Halt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Halt::Unimplemented { pc, insn, what } => {
                write!(f, "unimplemented at {pc:#018x}: {insn:08x} ({what}) `{}`", disasm::disasm(*pc, *insn))
            }
            Halt::Bus { pc, fault } => write!(f, "bus fault at pc {pc:#018x}: {fault}"),
            Halt::Unsupported { pc, what } => write!(f, "unsupported at {pc:#018x}: {what}"),
        }
    }
}

impl std::error::Error for Halt {}
