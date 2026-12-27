//! Shaders without branches, translated once into a flat list of simple
//! operations on one component each. That skips most of the interpreter's
//! work per instruction: operand decoding, swizzle copies and lane masks.
//! Anything unusual runs through the interpreter's own instruction.
//!
//! Operands are numbered slots: the [`V`]s at the start of [`State`].

use super::*;
use crate::simd::F;

pub(super) const SCRATCH: usize = 32;
pub(super) const CONSTS: usize = 512;

const OUT: u16 = 64 * 4;
const POSITION: u16 = OUT + 16 * 4;
const MISC: u16 = POSITION + 4;
const DEPTH: u16 = MISC + 4;
const PS: u16 = DEPTH + 1;
const TEMP: u16 = PS + 1;
const CONST: u16 = TEMP + SCRATCH as u16;
/// The first two constants never change.
const NIL: u16 = CONST;
const ONE: u16 = CONST + 1;
const SLOTS: usize = CONST as usize + CONSTS;
const _: () = assert!(std::mem::offset_of!(State, consts) == CONST as usize * size_of::<V>());

type Fun = unsafe fn(&mut State, &Op, &Shader, &Env);

#[derive(Clone, Copy)]
struct Op {
    f: Fun,
    d: u16,
    a: u16,
    b: u16,
    c: u16,
    pred: Option<bool>,
    /// The instruction, for operations that work on all of it.
    instr: u16,
}

#[derive(Clone)]
pub(super) struct Program {
    blocks: Vec<Block>,
    ops: Vec<Op>,
    /// Constant components to load: index, absolute, negated.
    consts: Vec<(u16, bool, bool)>,
}

#[derive(Clone)]
struct Block {
    cond: Cond,
    end: bool,
    ops: std::ops::Range<usize>,
}

/// # Safety
/// `n` must be below [`SLOTS`].
unsafe fn slot(s: &mut State, n: u16) -> &mut V {
    debug_assert!((n as usize) < SLOTS);
    // SAFETY: State is repr(C) and starts with SLOTS values of type V.
    unsafe { &mut *(s as *mut State as *mut V).add(n as usize) }
}

macro_rules! ops {
    ($($name:ident($($arg:ident),+) = $e:expr;)*) => {$(
        unsafe fn $name(s: &mut State, op: &Op, _: &Shader, _: &Env) {
            // SAFETY: the builder only makes slots in range.
            unsafe {
                $(let $arg = F::load(slot(s, op.$arg));)+
                $e.store(slot(s, op.d));
            }
        }
    )*};
}

/// Zero times anything is zero.
#[inline(always)]
fn product(a: F, b: F) -> F {
    let nil = F::splat(0.0);
    F::drop(F::eq(a, nil) | F::eq(b, nil), a * b)
}

#[inline(always)]
fn truth(m: F) -> F {
    F::keep(m, F::splat(1.0))
}

ops! {
    copy(a) = a;
    neg(a) = F::neg(a);
    abs(a) = F::abs(a);
    neg_abs(a) = F::neg(F::abs(a));
    clamp(a) = F::clamp(a);
    add(a, b) = (a + b);
    sub(a, b) = (a - b);
    times(a, b) = product(a, b);
    max(a, b) = F::select(F::ge(a, b), a, b);
    min(a, b) = F::select(F::gt(b, a), a, b);
    eq(a, b) = truth(F::eq(a, b));
    gt(a, b) = truth(F::gt(a, b));
    ge(a, b) = truth(F::ge(a, b));
    ne(a, b) = truth(F::ne(a, b));
    frc(a) = (a - F::floor(a));
    trunc(a) = F::trunc(a);
    floor(a) = F::floor(a);
    mad(a, b, c) = (product(a, b) + c);
    cnd_eq(a, b, c) = F::select(F::eq(a, F::splat(0.0)), b, c);
    cnd_ge(a, b, c) = F::select(F::ge(a, F::splat(0.0)), b, c);
    cnd_gt(a, b, c) = F::select(F::gt(a, F::splat(0.0)), b, c);
    exp(a) = a.map(f32::exp2);
    log_c(a) = a.map(|x| finite(x.log2()));
    log(a) = a.map(f32::log2);
    rcp_c(a) = (F::splat(1.0) / a).map(finite);
    rcp_f(a) = (F::splat(1.0) / a).map(flush_inf);
    rcp(a) = (F::splat(1.0) / a);
    rsq_c(a) = (F::splat(1.0) / F::sqrt(a)).map(finite);
    rsq_f(a) = (F::splat(1.0) / F::sqrt(a)).map(flush_inf);
    rsq(a) = (F::splat(1.0) / F::sqrt(a));
    sqrt(a) = F::sqrt(a);
    sin(a) = a.map(f32::sin);
    cos(a) = a.map(f32::cos);
}

unsafe fn copy_if(s: &mut State, op: &Op, _: &Shader, _: &Env) {
    let mask = s.predicated(op.pred == Some(true));
    // SAFETY: the builder only makes slots in range.
    unsafe {
        let v = F::load(slot(s, op.a));
        let d = slot(s, op.d);
        F::select(F::mask(mask), v, F::load(d)).store(d);
    }
}

/// The interpreter's version of an instruction.
unsafe fn whole(s: &mut State, op: &Op, sh: &Shader, env: &Env) {
    let on = |s: &State| op.pred.map_or(s.live, |p| s.live & s.predicated(p));
    match &sh.code[op.instr as usize] {
        Instr::Alu(a) => s.alu(a, sh, env, s.live),
        Instr::Vertex(v) => s.vertex_fetch(v, env, on(s)),
        Instr::Texture(t) => s.texture_fetch(t, env, on(s)),
        Instr::None => {}
    }
}

#[derive(Default)]
struct Builder {
    ops: Vec<Op>,
    consts: Vec<(u16, bool, bool)>,
    scratch: u16,
}

impl Builder {
    fn op(&mut self, f: Fun, args: &[u16]) -> u16 {
        let d = TEMP + self.scratch;
        self.scratch += 1;
        let arg = |n: usize| args.get(n).copied().unwrap_or(NIL);
        self.ops.push(Op { f, d, a: arg(0), b: arg(1), c: arg(2), pred: None, instr: 0 });
        d
    }

    fn modified(&mut self, slot: u16, is_abs: bool, is_neg: bool) -> u16 {
        match (is_abs, is_neg) {
            (false, false) => slot,
            (true, false) => self.op(abs, &[slot]),
            (false, true) => self.op(neg, &[slot]),
            (true, true) => self.op(neg_abs, &[slot]),
        }
    }

    fn source(&mut self, s: &Src, comp: usize) -> u16 {
        let at = s.index as u16 * 4 + s.swiz[comp] as u16;
        if s.temp {
            return self.modified(at, s.abs, s.neg);
        }
        let key = (at, s.abs, s.neg);
        let n = self.consts.iter().position(|c| *c == key).unwrap_or_else(|| {
            self.consts.push(key);
            self.consts.len() - 1
        });
        ONE + 1 + n as u16
    }

    /// Component `comp` of the vector half.
    fn vector(&mut self, a: &Alu, comp: usize, dot: &mut Option<u16>) -> u16 {
        let two = |f: Fun| (f, 2);
        let (f, n): (Fun, usize) = match a.vop {
            0 => two(add),
            1 => two(times),
            2 => two(max),
            3 => two(min),
            4 => two(eq),
            5 => two(gt),
            6 => two(ge),
            7 => two(ne),
            8 => (frc, 1),
            9 => (trunc, 1),
            10 => (floor, 1),
            11 => (mad, 3),
            12 => (cnd_eq, 3),
            13 => (cnd_ge, 3),
            14 => (cnd_gt, 3),
            28 => {
                return match comp {
                    0 => ONE,
                    1 => {
                        let v = [self.source(&a.src[0], 1), self.source(&a.src[1], 1)];
                        self.op(times, &v)
                    }
                    n => self.source(&a.src[n - 2], n),
                };
            }
            // Dot products and the largest component give one value.
            _ => {
                if let Some(v) = *dot {
                    return v;
                }
                let v = if a.vop == 19 {
                    let v = [0, 1, 2, 3].map(|c| self.source(&a.src[0], c));
                    let (p, q) = (self.op(max, &v[..2]), self.op(max, &v[2..]));
                    self.op(max, &[p, q])
                } else {
                    let mut sum = NIL;
                    for c in 0..[4, 3, 2][a.vop as usize - 15] {
                        let v = [self.source(&a.src[0], c), self.source(&a.src[1], c), sum];
                        sum = if c == 0 { self.op(times, &v[..2]) } else { self.op(mad, &v) };
                    }
                    if a.vop == 17 {
                        let d = self.source(&a.src[2], 0);
                        sum = self.op(add, &[sum, d]);
                    }
                    sum
                };
                *dot = Some(v);
                return v;
            }
        };
        let v: Vec<u16> = (0..n).map(|n| self.source(&a.src[n], comp)).collect();
        if a.vop == 2 && v[0] == v[1] { v[0] } else { self.op(f, &v) }
    }

    fn scalar(&mut self, a: &Alu) -> u16 {
        if a.sop == 50 {
            return PS;
        }
        let x = self.source(&a.src[2], 3);
        let (f, other): (Fun, u8) = match a.sop {
            0 | 44 | 45 => (add, 1),
            1 => (add, 2),
            2 | 42 | 43 => (times, 1),
            3 => (times, 2),
            5 => (max, 1),
            6 => (min, 1),
            7 => (eq, 0),
            8 => (gt, 0),
            9 => (ge, 0),
            10 => (ne, 0),
            11 => (frc, 0),
            12 => (trunc, 0),
            13 => (floor, 0),
            14 => (exp, 0),
            15 => (log_c, 0),
            16 => (log, 0),
            17 => (rcp_c, 0),
            18 => (rcp_f, 0),
            19 => (rcp, 0),
            20 => (rsq_c, 0),
            21 => (rsq_f, 0),
            22 => (rsq, 0),
            25 | 46 | 47 => (sub, 1),
            26 => (sub, 2),
            40 => (sqrt, 0),
            48 => (sin, 0),
            _ => (cos, 0),
        };
        let y = match other {
            // Comparisons are against zero.
            0 => NIL,
            2 => PS,
            _ if (42..=47).contains(&a.sop) => {
                let at = (a.sreg as u16 & 63) * 4 + a.sreg_comp as u16;
                self.modified(at, a.src[2].abs, a.src[2].neg)
            }
            _ => self.source(&a.src[2], 0),
        };
        self.op(f, &[x, y])
    }

    /// Append an ALU instruction. `keep_ps` when a later one reads the
    /// previous scalar result.
    fn alu(&mut self, a: &Alu, instr: u16, keep_ps: bool) {
        let simple = a.src.iter().all(|s| s.rel == Rel::None)
            && !a.vdst_rel
            && !a.sdst_rel
            && !(a.export && export::MEMORY.contains(&(a.vdst as usize)))
            && matches!(a.vop, 0..=17 | 19 | 28)
            && matches!(a.sop, 0..=3 | 5..=22 | 25 | 26 | 40 | 42..=50);
        if !simple {
            self.ops.push(Op { f: whole, d: NIL, a: NIL, b: NIL, c: NIL, pred: None, instr });
            return;
        }
        self.scratch = 0;
        let start = self.ops.len();
        let slot = |index: u8, comp: usize| {
            let c = comp as u16;
            if !a.export {
                return Some(index as u16 * 4 + c);
            }
            match index as usize {
                n @ 0..16 => Some(OUT + 4 * n as u16 + c),
                export::POSITION => Some(POSITION + c),
                export::POINT_SIZE => Some(MISC + c),
                export::DEPTH if comp == 0 => Some(DEPTH),
                _ => None,
            }
        };
        // Which slots get which values once every operand has been read.
        let mut moves: Vec<(u16, u16)> = Vec::new();
        let mut dot = None;
        for c in 0..4 {
            if a.vmask >> c & 1 != 0 {
                let mut v = self.vector(a, c, &mut dot);
                if a.vclamp {
                    v = self.op(clamp, &[v]);
                }
                moves.extend(slot(a.vdst, c).map(|d| (d, v)));
            }
        }
        if a.smask != 0 || keep_ps && (a.sop != 50 || a.sclamp) {
            let mut v = self.scalar(a);
            if a.sclamp {
                v = self.op(clamp, &[v]);
            }
            for c in (0..4).filter(|c| a.smask >> c & 1 != 0) {
                if let Some(d) = slot(a.sdst, c) {
                    // Where both halves write a component the scalar wins.
                    moves.retain(|m| m.0 != d);
                    moves.push((d, v));
                }
            }
            if keep_ps && v != PS {
                moves.push((PS, v));
            }
        }
        for c in 0..4 {
            let fixed = if a.zeros >> c & 1 != 0 { NIL } else { ONE };
            if (a.zeros | a.ones) >> c & 1 != 0 {
                moves.extend(slot(a.vdst, c).map(|d| (d, fixed)));
            }
        }
        if a.pred.is_none() {
            self.write_directly(start, &mut moves);
        }
        // A move must not overwrite what a later one still reads.
        for n in 0..moves.len() {
            let v = moves[n].1;
            if v < TEMP && moves[..n].iter().any(|m| m.0 == v) {
                let t = self.op(copy, &[v]);
                moves.iter_mut().filter(|m| m.1 == v).for_each(|m| m.1 = t);
            }
        }
        for (d, v) in moves {
            let f = if a.pred.is_some() { copy_if } else { copy };
            self.ops.push(Op { f, d, a: v, b: NIL, c: NIL, pred: a.pred, instr });
        }
    }

    /// Let operations since `start` put their results in place themselves
    /// where nothing after them still needs what is there.
    fn write_directly(&mut self, start: usize, moves: &mut Vec<(u16, u16)>) {
        let mut n = 0;
        while n < moves.len() {
            let (d, t) = moves[n];
            let from = (start..self.ops.len()).rev().find(|&p| self.ops[p].d == t);
            let free =
                |p: usize| self.ops[p + 1..].iter().all(|o| o.d != d && ![o.a, o.b, o.c].contains(&d)) && !moves.iter().any(|m| m.1 == d);
            let Some(p) = from.filter(|&p| t >= TEMP && free(p)) else {
                n += 1;
                continue;
            };
            self.ops[p].d = d;
            let swap = |v: &mut u16| {
                if *v == t {
                    *v = d;
                }
            };
            for o in &mut self.ops[p + 1..] {
                swap(&mut o.a);
                swap(&mut o.b);
                swap(&mut o.c);
            }
            moves.remove(n);
            moves.iter_mut().for_each(|m| swap(&mut m.1));
        }
    }
}

impl Program {
    /// None for shaders with branches, loops or calls.
    pub(super) fn new(sh: &Shader) -> Option<Program> {
        let mut b = Builder::default();
        let mut blocks = Vec::new();
        for cf in &sh.cf {
            let (addr, count, cond, end) = match *cf {
                Cf::Nop => continue,
                Cf::Exec { addr, count, cond, end } if !matches!(cond, Cond::Pred(_)) => (addr, count, cond, end),
                _ => return None,
            };
            let first = b.ops.len();
            let range = addr as usize..(addr as usize + count as usize).min(sh.code.len());
            for n in range.clone() {
                let pred = match &sh.code[n] {
                    Instr::Alu(a) => {
                        // Assume another block reads the scalar result.
                        let next = sh.code[n + 1..range.end].iter().find_map(|i| match i {
                            Instr::Alu(a) if matches!(a.sop, 1 | 3 | 4 | 26 | 41 | 51..) || a.sop == 50 && (a.smask != 0 || a.sclamp) => {
                                Some(true)
                            }
                            Instr::Alu(a) if a.sop != 50 && a.pred.is_none() => Some(false),
                            _ => None,
                        });
                        b.alu(a, n as u16, next.unwrap_or(true));
                        continue;
                    }
                    Instr::Vertex(v) => v.pred,
                    Instr::Texture(t) => t.pred,
                    Instr::None => continue,
                };
                b.ops.push(Op { f: whole, d: NIL, a: NIL, b: NIL, c: NIL, pred, instr: n as u16 });
            }
            blocks.push(Block { cond, end, ops: first..b.ops.len() });
        }
        (b.consts.len() + 2 <= CONSTS).then_some(Program { blocks, ops: b.ops, consts: b.consts })
    }
}

impl State {
    /// Load the constants a shader uses. Needed before [`State::run`]
    /// whenever the shader or the registers have changed.
    pub fn prepare(&mut self, sh: &Shader, env: &Env) {
        let Some(p) = &sh.program else { return };
        let base = sh.constants(env) as usize * 4;
        for (&(at, is_abs, is_neg), slot) in p.consts.iter().zip(&mut self.consts[2..]) {
            let v = f32::from_bits(env.regs[sreg::ALU + (base + at as usize & 0x7FF)]);
            let v = if is_abs { v.abs() } else { v };
            *slot = [if is_neg { -v } else { v }; LANES];
        }
    }

    pub(super) fn run_program(&mut self, p: &Program, sh: &Shader, env: &Env) {
        for b in &p.blocks {
            if self.holds(b.cond, env, Mask::MAX) == 0 {
                continue;
            }
            for op in &p.ops[b.ops.clone()] {
                // SAFETY: the builder only makes slots in range.
                unsafe { (op.f)(self, op, sh, env) };
            }
            if b.end {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Random instructions give the same registers and exports as in the
    /// interpreter.
    #[test]
    fn programs_agree_with_the_interpreter() {
        let mut seed = 0x1234_5678_9ABC_DEF1u64;
        let mut rand = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut regs = vec![0u32; 0x8000];
        for r in &mut regs[sreg::ALU..sreg::ALU + 0x800] {
            *r = ((rand() % 64) as f32 / 8.0 - 4.0).to_bits();
        }
        let env = Env { regs: &regs, ram: &[], textures: &[] };
        let mut simple = 0;
        for round in 0..3000 {
            const N: usize = 6;
            let exec = 2u64 << 44 | (N as u64) << 12 | 1;
            let mut words = vec![exec as u32, (exec >> 32) as u32, 0];
            for _ in 0..N {
                let mut w = [rand() as u32, rand() as u32, rand() as u32];
                // Few registers, so that instructions depend on each other.
                w[0] &= !(0x3C | 0x3C << 8 | 1 << 6 | 1 << 14);
                w[2] &= !0x7C_7C7C;
                w[1] &= !(3 << 30);
                if round % 2 == 0 {
                    w[1] &= !(1 << 28);
                }
                words.extend(w);
            }
            let sh = Shader::new(Kind::Pixel, &words);
            let mut slow = sh.clone();
            slow.program = None;
            let program = sh.program.as_ref().unwrap();
            simple += program.ops.iter().filter(|o| o.f as usize != whole as Fun as usize).count();
            let mut a = Box::new(State::default());
            for v in a.r.iter_mut().flatten().flatten() {
                *v = (rand() % 64) as f32 / 8.0 - 4.0;
            }
            let mut b = Box::new(State { r: a.r, ..Default::default() });
            a.prepare(&sh, &env);
            a.run(&sh, &env, Mask::MAX);
            b.run(&slow, &env, Mask::MAX);
            let bits = |s: &State| -> Vec<u32> {
                let all = s.r.iter().chain(&s.out).chain([&s.position, &s.misc]).flatten().chain([&s.depth, &s.ps]);
                // Any NaN is as good as another, and so is either zero.
                all.flatten().map(|v| if v.is_nan() { 1 } else { (v + 0.0).to_bits() }).collect()
            };
            let (x, y) = (bits(&a), bits(&b));
            let wrong = x.iter().zip(&y).position(|(x, y)| x != y);
            assert!(
                wrong.is_none(),
                "round {round}: slot {:?} {:x} {:x}\n{:#?}",
                wrong.map(|n| (n / LANES, n % LANES)),
                x[wrong.unwrap()],
                y[wrong.unwrap()],
                sh.code
            );
            assert_eq!((a.killed, a.pred), (b.killed, b.pred), "round {round}");
        }
        assert!(simple > 10_000, "most instructions should not need the interpreter: {simple}");
    }
}
