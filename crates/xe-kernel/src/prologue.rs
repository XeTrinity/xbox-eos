//! What the start of a function does to the registers: where it puts those that
//! its caller wants back.
//!
//! Nothing in a program says that, unlike on other processors, so it is read
//! from the instructions themselves. They are followed without their values, only
//! with where each value came from.

use xe_cpu::Insn;

/// More instructions than the start of any function has, helpers included.
const MOST: usize = 0x400;
const LR: u32 = 8;

/// A register as it was when the function was called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Register {
    General(u8),
    Fraction(u8),
    Vector(u8),
    /// Where to return to.
    Link,
    Conditions,
}

/// A register that has been put on the stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Saved {
    pub register: Register,
    /// Bytes from the caller's stack pointer.
    pub at: i32,
    /// Whether only the low half was stored.
    pub half: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Prologue {
    pub saved: Vec<Saved>,
    /// Whether the function has a frame of its own yet. Its first word is then
    /// the caller's stack pointer.
    pub framed: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Value {
    Was(Register),
    /// So many bytes from the caller's stack pointer.
    Stack(i32),
    Number(i32),
    Unknown,
}
use Value::{Number, Stack, Unknown, Was};

impl Value {
    fn plus(self, other: Value) -> Value {
        match (self, other) {
            (Number(a), Number(b)) => Number(a.wrapping_add(b)),
            (Stack(a), Number(b)) | (Number(b), Stack(a)) => Stack(a.wrapping_add(b)),
            _ => Unknown,
        }
    }
}

/// Follow a function from `start` until `end`, which is not run any more. None
/// if a register that has to come back goes to an unknown place.
pub fn follow(read: &mut dyn FnMut(u32) -> Option<u32>, start: u32, end: u32) -> Option<Prologue> {
    let mut out = Prologue::default();
    let mut regs: [Value; 32] = std::array::from_fn(|i| Was(Register::General(i as u8)));
    regs[1] = Stack(0);
    let mut link = Was(Register::Link);
    let mut pc = start;
    // Where the helper returns to that is being run.
    let mut back = None;
    for _ in 0..MOST {
        if pc == end || pc.wrapping_sub(start) >= end.wrapping_sub(start) && back.is_none() {
            break;
        }
        let word = read(pc)?;
        let i = Insn(word);
        let (t, a, b) = (i.rt(), i.ra(), i.rb());
        let base = if a == 0 { Number(0) } else { regs[a] };
        let near = base.plus(Number(i.simm() as i32));
        let far = base.plus(regs[b]);
        let mut save = |value: Value, to: Value, half: bool| {
            let Was(register) = value else { return Some(()) };
            let Stack(at) = to else { return (!comes_back(register)).then_some(()) };
            if comes_back(register) && !out.saved.iter().any(|s| s.register == register) {
                out.saved.push(Saved { register, at, half });
            }
            Some(())
        };
        pc = pc.wrapping_add(4);
        match (i.opcd(), i.xo10()) {
            (14, _) => regs[t] = near,
            (15, _) => regs[t] = base.plus(Number((i.simm() as i32) << 16)),
            (24, _) => {
                regs[a] = match regs[t] {
                    Number(n) => Number(n | i.uimm() as i32),
                    v if i.uimm() == 0 => v,
                    _ => Unknown,
                }
            }
            (36, _) => save(regs[t], near, true)?,
            (62, _) if word & 3 == 0 => save(regs[t], base.plus(Number(i.ds() as i32)), false)?,
            (54, _) => save(Was(Register::Fraction(t as u8)), near, false)?,
            // stvx, stvxl
            (31, 231 | 487) => save(Was(Register::Vector(t as u8)), far, false)?,
            // stvx128, stvxl128: two more bits of the register are at the end
            (4, _) if matches!(word & 0x7F3, 0x1C3 | 0x3C3) => {
                save(Was(Register::Vector((t as u32 | (word >> 2 & 3) << 5) as u8)), far, false)?;
            }
            // stwu, stdu, stwux, stdux
            (37, _) if a == 1 => (regs[1], out.framed) = (near, true),
            (62, _) if a == 1 => (regs[1], out.framed) = (base.plus(Number(i.ds() as i32)), true),
            (31, 183 | 181) if a == 1 => (regs[1], out.framed) = (far, true),
            (31, 444) if t == b => regs[a] = regs[t],
            (31, 339) if i.spr() == LR => regs[t] = link,
            (31, 467) if i.spr() == LR => link = regs[t],
            (31, 19) => regs[t] = Was(Register::Conditions),
            (18, _) if i.lk() && back.is_none() => {
                back = Some(pc);
                link = Unknown;
                pc = pc.wrapping_sub(4).wrapping_add(i.li() as u32);
            }
            (19, 16) if i.bo() & 0x14 == 0x14 => match back.take() {
                Some(to) => pc = to,
                None => break,
            },
            // Helpers look whether there is enough stack, over and over. It
            // makes no difference to the registers that count.
            (16, _) => {}
            (18 | 19, _) if back.is_none() => break,
            (18, _) => pc = pc.wrapping_sub(4).wrapping_add(i.li() as u32),
            // Comparisons and stores change no register.
            (3 | 10 | 11 | 38 | 44 | 52, _) | (31, 0 | 4 | 32 | 598 | 150 | 151 | 149) => {}
            // Of anything else it is enough to know what it may change.
            _ => {
                for r in [t, a].into_iter().filter(|&r| r != 1) {
                    regs[r] = Unknown;
                }
            }
        }
    }
    Some(out)
}

/// Whether a function has to leave a register as it was.
fn comes_back(r: Register) -> bool {
    match r {
        Register::General(n) | Register::Fraction(n) => n >= 14,
        // Nobody saves one that need not come back.
        Register::Vector(_) | Register::Link | Register::Conditions => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use xe_cpu::asm;

    fn read(code: &[u32]) -> impl FnMut(u32) -> Option<u32> {
        |at| code.get(at as usize / 4).copied()
    }

    #[test]
    fn registers_are_found_on_the_stack_also_when_a_helper_put_them_there() {
        let code = [
            asm::mflr(12),
            asm::bl(5 * 4),
            asm::stfd(31, 1, -0x20),
            asm::stwu(1, 1, -0x90),
            asm::mr(31, 3),
            asm::nop(),
            // The helper.
            asm::std(30, 1, -0x18),
            asm::std(31, 1, -0x10),
            asm::stw(12, 1, -8),
            asm::blr(),
        ];
        let at = |register, at, half| Saved { register, at, half };
        let all = follow(&mut read(&code), 0, 4 * 4).unwrap();
        assert!(all.framed);
        assert_eq!(
            all.saved,
            [
                at(Register::General(30), -0x18, false),
                at(Register::General(31), -0x10, false),
                at(Register::Link, -8, true),
                at(Register::Fraction(31), -0x20, false),
            ]
        );
        // In the middle of it, only what has been done counts.
        let some = follow(&mut read(&code), 0, 2 * 4).unwrap();
        assert!(!some.framed);
        assert_eq!(some.saved.len(), 3);
    }

    #[test]
    fn a_large_frame_is_still_known_after_its_size_was_loaded() {
        let code = [
            asm::mflr(12),
            asm::stw(12, 1, -8),
            asm::lis(12, -2),
            asm::ori(12, 12, 0x8000),
            (31 << 26) | (1 << 21) | (1 << 16) | (12 << 11) | (183 << 1),
            asm::std(31, 1, 0x40),
        ];
        let p = follow(&mut read(&code), 0, 6 * 4).unwrap();
        assert!(p.framed);
        assert_eq!(p.saved[1], Saved { register: Register::General(31), at: -0x1_8000 + 0x40, half: false });
    }

    #[test]
    fn a_register_that_goes_to_an_unknown_place_is_not_passed_over() {
        let code = [asm::lwz(11, 3, 0), asm::std(31, 11, 0)];
        assert_eq!(follow(&mut read(&code), 0, 2 * 4), None);
    }
}
