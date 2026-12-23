//! The vector unit's share of [`crate::translate`]: the common VMX and
//! VMX128 instructions.
//!
//! Vector registers stay in the [`Thread`]; each is a host-order u128, so
//! element 0 of the architecture is the highest host lane. Float operations
//! assume non-Java mode and flush denormals themselves; a NaN goes to the
//! interpreter.

use std::mem::offset_of;

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::types::{F32X4, I8, I8X16, I16X8, I32, I32X4, I64, I64X2};
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, Value};
use xe_cpu::Thread;
use xe_cpu::d3d;
use xe_cpu::insn::Insn;

use crate::translate::{CR, Tr};

fn vd128(w: u32) -> usize {
    ((w >> 21 & 31) | (w >> 2 & 3) << 5) as usize
}
fn va128(w: u32) -> usize {
    ((w >> 16 & 31) | (w >> 5 & 1) << 5 | (w >> 10 & 1) << 6) as usize
}
fn vb128(w: u32) -> usize {
    ((w >> 11 & 31) | (w & 3) << 5) as usize
}

#[derive(Clone, Copy)]
enum Mem {
    Lvsl,
    Lvsr,
    Lvx,
    Stvx,
    Lvewx,
    Stvewx,
    Lvlx,
    Lvrx,
    Stvlx,
    Stvrx,
}

/// `[0, 1, ..., 15]`, the lane numbers.
const LANES: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
const REVERSED: [u8; 16] = [15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0];

fn cast() -> MemFlagsData {
    MemFlagsData::new().with_endianness(ir::Endianness::Little)
}

impl Tr<'_, '_> {
    fn vget(&mut self, r: usize, ty: ir::Type) -> Value {
        let f = MemFlagsData::trusted().with_alias_region(Some(self.vectors));
        self.b.ins().load(ty, f, self.thread, (offset_of!(Thread, vr) + 16 * r) as i32)
    }

    fn vset(&mut self, r: usize, v: Value) {
        let f = MemFlagsData::trusted().with_alias_region(Some(self.vectors));
        self.b.ins().store(f, v, self.thread, (offset_of!(Thread, vr) + 16 * r) as i32);
    }

    fn vbytes(&mut self, b: [u8; 16]) -> Value {
        let c = self.b.func.dfg.constants.insert(b.to_vec().into());
        self.b.ins().vconst(I8X16, c)
    }

    fn vword(&mut self, w: u32) -> Value {
        let c = self.b.func.dfg.constants.insert(w.to_le_bytes().repeat(4).into());
        self.b.ins().vconst(I32X4, c)
    }

    /// Four words, element 0 first.
    fn vwords(&mut self, w: [u32; 4]) -> Value {
        let c = self.b.func.dfg.constants.insert(w.iter().rev().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>().into());
        self.b.ins().vconst(I32X4, c)
    }

    fn vcast(&mut self, ty: ir::Type, v: Value) -> Value {
        self.b.ins().bitcast(ty, cast(), v)
    }

    /// Bytes picked from `a` (0-15) and `b` (16-31), numbered and ordered
    /// the architecture's way.
    fn pick(&mut self, a: Value, b: Value, from: impl Fn(usize) -> usize) -> Value {
        let mask: [u8; 16] = std::array::from_fn(|host| {
            let g = from(15 - host);
            (if g < 16 { 15 - g } else { 47 - g }) as u8
        });
        let mask = self.b.func.dfg.immediates.push(mask.to_vec().into());
        self.b.ins().shuffle(a, b, mask)
    }

    fn merge(&mut self, a: usize, b: usize, size: usize, high: bool) -> Value {
        let (a, b) = (self.vget(a, I8X16), self.vget(b, I8X16));
        self.pick(a, b, |g| {
            let (pair, k) = (g / (2 * size), g % (2 * size));
            pair * size + if high { 0 } else { 8 } + if k < size { k } else { 16 + k - size }
        })
    }

    fn splat(&mut self, v: usize, size: usize, idx: usize) -> Value {
        let v = self.vget(v, I8X16);
        self.pick(v, v, |g| (idx * size & 15) + g % size)
    }

    // ---- memory --------------------------------------------------------

    fn vmem(&mut self, i: Insn, kind: Mem, r: usize) {
        let (a, b) = (self.base(i), self.get(i.rb()));
        let ea = self.b.ins().iadd(a, b);
        match kind {
            Mem::Lvsl | Mem::Lvsr => {
                let sh = self.low_bits(ea);
                let v = if matches!(kind, Mem::Lvsl) {
                    let s = self.b.ins().splat(I8X16, sh);
                    let k = self.vbytes(REVERSED);
                    self.b.ins().iadd(s, k)
                } else {
                    let s = self.b.ins().splat(I8X16, sh);
                    let k = self.vbytes(REVERSED.map(|x| x + 16));
                    self.b.ins().isub(k, s)
                };
                self.vset(r, v);
            }
            Mem::Lvx => {
                let v = self.vload(ea);
                self.vset(r, v);
            }
            Mem::Stvx => {
                let v = self.vget(r, I8X16);
                self.vstore(ea, v);
            }
            Mem::Lvewx | Mem::Stvewx => {
                let at = self.b.ins().band_imm_u(ea, 12);
                let top = self.imm((offset_of!(Thread, vr) + 16 * r + 12) as i64);
                let at = self.b.ins().isub(top, at);
                let slot = self.b.ins().iadd(self.thread, at);
                let ea = self.b.ins().band_imm_s(ea, -4);
                let f = MemFlagsData::trusted().with_alias_region(Some(self.vectors));
                if matches!(kind, Mem::Lvewx) {
                    let v = self.load(ea, crate::translate::plain(4));
                    let v = self.low(v);
                    self.b.ins().store(f, v, slot, 0);
                } else {
                    let v = self.b.ins().uload32(f, slot, 0);
                    self.store(ea, crate::translate::plain(4), v);
                }
            }
            Mem::Lvlx | Mem::Lvrx => {
                let sh = self.low_bits(ea);
                let q = self.vload(ea);
                let by = self.octets(sh, matches!(kind, Mem::Lvrx));
                let v = self.b.ins().swizzle(q, by);
                self.vset(r, v);
            }
            Mem::Stvlx | Mem::Stvrx => {
                // Read the line's quarter back, replace a part and store it
                // all. Nothing else runs in between.
                let right = matches!(kind, Mem::Stvrx);
                let sh = self.low_bits(ea);
                let done = self.b.create_block();
                if right {
                    let some = self.b.create_block();
                    self.b.ins().brif(sh, some, &[], done, &[]);
                    self.b.switch_to_block(some);
                }
                let v = self.vget(r, I8X16);
                let old = self.vload(ea);
                // The inverse of the load's shift, applied to the register.
                let k = self.vbytes(LANES);
                let s = self.b.ins().splat(I8X16, sh);
                let by = if right {
                    let k = self.b.ins().iadd(k, s);
                    let n = self.vbytes([16; 16]);
                    self.b.ins().isub(k, n)
                } else {
                    self.b.ins().iadd(k, s)
                };
                let new = self.b.ins().swizzle(v, by);
                let n = self.vbytes([16; 16]);
                let mine = self.b.ins().icmp(IntCC::UnsignedLessThan, by, n);
                let v = self.b.ins().bitselect(mine, new, old);
                self.vstore(ea, v);
                self.b.ins().jump(done, &[]);
                self.b.switch_to_block(done);
            }
        }
    }

    /// `ea & 15` as a byte.
    fn low_bits(&mut self, ea: Value) -> Value {
        let x = self.b.ins().ireduce(I8, ea);
        self.b.ins().band_imm_u(x, 15)
    }

    /// A swizzle that moves a register left by `sh` bytes, or right by
    /// 16 - `sh`, filling with zeros.
    fn octets(&mut self, sh: Value, right: bool) -> Value {
        let s = self.b.ins().splat(I8X16, sh);
        let k = self.vbytes(if right { LANES.map(|x| x + 16) } else { LANES });
        self.b.ins().isub(k, s)
    }

    // ---- floats --------------------------------------------------------

    /// Denormals to zeros of the same sign.
    fn flush(&mut self, v: Value) -> Value {
        let v = self.vcast(I32X4, v);
        let exp = self.vword(0x7F80_0000);
        let e = self.b.ins().band(v, exp);
        let zero = self.vword(0);
        let tiny = self.b.ins().icmp(IntCC::Equal, e, zero);
        let one = self.b.ins().iconst(I32, 1);
        let bits = self.b.ins().ushr(tiny, one);
        let v = self.b.ins().band_not(v, bits);
        self.vcast(F32X4, v)
    }

    fn vfloat(&mut self, r: usize) -> Value {
        let v = self.vget(r, I32X4);
        self.flush(v)
    }

    fn bail_if_any(&mut self, mask: Value) {
        let any = self.b.ins().vany_true(mask);
        self.bail_if(any);
    }

    /// Store a float result, unless there is a NaN in it.
    fn vfinish(&mut self, d: usize, r: Value) {
        let nan = self.b.ins().fcmp(FloatCC::Unordered, r, r);
        self.bail_if_any(nan);
        let r = self.flush(r);
        self.vset(d, r);
    }

    /// `x * y + z`, or `-(x * y - z)`.
    fn vmadd(&mut self, d: usize, x: usize, y: usize, z: usize, negative: bool) {
        let (x, y, z) = (self.vfloat(x), self.vfloat(y), self.vfloat(z));
        let z = if negative { self.b.ins().fneg(z) } else { z };
        let r = self.b.ins().fma(x, y, z);
        let r = if negative { self.b.ins().fneg(r) } else { r };
        self.vfinish(d, r);
    }

    fn vminmax(&mut self, d: usize, a: usize, b: usize, max: bool) {
        let (x, y) = (self.vfloat(a), self.vfloat(b));
        let nan = self.b.ins().fcmp(FloatCC::Unordered, x, y);
        self.bail_if_any(nan);
        let past = self.b.ins().fcmp(if max { FloatCC::GreaterThan } else { FloatCC::LessThan }, x, y);
        let same = self.b.ins().fcmp(FloatCC::Equal, x, y);
        // Of two zeros, the maximum is the positive one.
        let (xi, yi) = (self.vcast(I32X4, x), self.vcast(I32X4, y));
        let zero = self.vword(0);
        let neg = self.b.ins().icmp(IntCC::SignedLessThan, if max { yi } else { xi }, zero);
        let tie = self.b.ins().band(same, neg);
        let first = self.b.ins().bor(past, tie);
        let r = self.b.ins().bitselect(first, xi, yi);
        self.vset(d, r);
    }

    /// Dot product of the first `n` elements, to all four.
    fn vdot(&mut self, d: usize, a: usize, b: usize, n: u8) {
        let (x, y) = (self.vfloat(a), self.vfloat(b));
        let p = self.b.ins().fmul(x, y);
        let mut sum = self.b.ins().f32const(0.0);
        for k in 0..n {
            let e = self.b.ins().extractlane(p, 3 - k);
            sum = self.b.ins().fadd(sum, e);
        }
        let nan = self.b.ins().fcmp(FloatCC::Unordered, sum, sum);
        self.bail_if(nan);
        let r = self.b.ins().splat(F32X4, sum);
        let r = self.flush(r);
        self.vset(d, r);
    }

    fn vround(&mut self, d: usize, b: usize, how: u32) {
        let x = self.vfloat(b);
        let r = match how {
            0 => self.b.ins().floor(x),
            1 => self.b.ins().nearest(x),
            2 => self.b.ins().ceil(x),
            _ => self.b.ins().trunc(x),
        };
        self.vfinish(d, r);
    }

    fn vestimate(&mut self, d: usize, b: usize, root: bool) {
        let x = self.vfloat(b);
        let x = if root { self.b.ins().sqrt(x) } else { x };
        let one = self.vword(1f32.to_bits());
        let one = self.vcast(F32X4, one);
        let r = self.b.ins().fdiv(one, x);
        self.vfinish(d, r);
    }

    /// Fixed-point words to floats: divide by 2^`by`.
    fn vfrom_int(&mut self, d: usize, b: usize, by: u32, signed: bool) {
        let x = self.vget(b, I32X4);
        let f = if signed { self.b.ins().fcvt_from_sint(F32X4, x) } else { self.b.ins().fcvt_from_uint(F32X4, x) };
        let k = self.vword((0.5f32).powi(by as i32).to_bits());
        let k = self.vcast(F32X4, k);
        let r = self.b.ins().fmul(f, k);
        self.vset(d, r);
    }

    /// Floats to fixed-point words. Saturating is rare here, so it is left
    /// to the interpreter.
    fn vto_int(&mut self, d: usize, b: usize, by: u32, signed: bool) {
        let x = self.vget(b, F32X4);
        let k = self.vword((2f32).powi(by as i32).to_bits());
        let k = self.vcast(F32X4, k);
        let x = self.b.ins().fmul(x, k);
        let (hi, lo) = if signed { ((2f32).powi(31), -(2f32).powi(31)) } else { ((2f32).powi(32), 0.0) };
        let (hi, lo) = (self.vword(hi.to_bits()), self.vword(lo.to_bits()));
        let (hi, lo) = (self.vcast(F32X4, hi), self.vcast(F32X4, lo));
        let over = self.b.ins().fcmp(FloatCC::GreaterThanOrEqual, x, hi);
        let under = self.b.ins().fcmp(FloatCC::LessThan, x, lo);
        let out = self.b.ins().bor(over, under);
        self.bail_if_any(out);
        let r = if signed { self.b.ins().fcvt_to_sint_sat(I32X4, x) } else { self.b.ins().fcvt_to_uint_sat(I32X4, x) };
        self.vset(d, r);
    }

    // ---- integers ------------------------------------------------------

    /// Set the sticky bit if two vectors differ.
    fn vsat(&mut self, a: Value, b: Value) {
        let (a, b) = (self.vcast(I32X4, a), self.vcast(I32X4, b));
        let diff = self.b.ins().bxor(a, b);
        let any = self.b.ins().vany_true(diff);
        let (set, on) = (self.b.create_block(), self.b.create_block());
        self.b.set_cold_block(set);
        self.b.ins().brif(any, set, &[], on, &[]);
        self.b.switch_to_block(set);
        let f = MemFlagsData::trusted().with_alias_region(Some(self.vectors));
        let at = offset_of!(Thread, vscr) as i32;
        let old = self.b.ins().load(I32, f, self.thread, at);
        let new = self.b.ins().bor_imm_u(old, 1);
        self.b.ins().store(f, new, self.thread, at);
        self.b.ins().jump(on, &[]);
        self.b.switch_to_block(on);
    }

    fn vadd_saturating(&mut self, d: usize, a: usize, b: usize, ty: ir::Type, signed: bool, subtract: bool) {
        let (x, y) = (self.vget(a, ty), self.vget(b, ty));
        let r = match (signed, subtract) {
            (false, false) => self.b.ins().uadd_sat(x, y),
            (true, false) => self.b.ins().sadd_sat(x, y),
            (false, true) => self.b.ins().usub_sat(x, y),
            (true, true) => self.b.ins().ssub_sat(x, y),
        };
        let plain = if subtract { self.b.ins().isub(x, y) } else { self.b.ins().iadd(x, y) };
        self.vset(d, r);
        self.vsat(r, plain);
    }

    /// Unsigned words, which the host has no saturating operation for.
    fn vadd_words(&mut self, d: usize, a: usize, b: usize, subtract: bool) {
        let (x, y) = (self.vget(a, I32X4), self.vget(b, I32X4));
        let plain = if subtract { self.b.ins().isub(x, y) } else { self.b.ins().iadd(x, y) };
        let past = self.b.ins().icmp(IntCC::UnsignedGreaterThan, if subtract { y } else { x }, if subtract { x } else { plain });
        let r = if subtract { self.b.ins().band_not(plain, past) } else { self.b.ins().bor(plain, past) };
        self.vset(d, r);
        self.vsat(r, plain);
    }

    /// Shift the whole register by the octets or bits its last byte says.
    fn vshift_all(&mut self, d: usize, a: usize, b: usize, octets: bool, left: bool) {
        let y = self.vget(b, I8X16);
        let n = self.b.ins().extractlane(y, 0);
        let r = if octets {
            let x = self.vget(a, I8X16);
            let n = self.b.ins().ushr_imm_u(n, 3);
            let n = self.b.ins().band_imm_u(n, 15);
            let (n, k) = (self.b.ins().splat(I8X16, n), self.vbytes(LANES));
            let from = if left { self.b.ins().isub(k, n) } else { self.b.ins().iadd(k, n) };
            self.b.ins().swizzle(x, from)
        } else {
            let x = self.vget(a, I64X2);
            let n = self.b.ins().band_imm_u(n, 7);
            let back = self.b.ins().bxor_imm_u(n, 63);
            let bytes = self.vcast(I8X16, x);
            let zero = self.vbytes([0; 16]);
            // The half that bits come from, in the place they go to.
            let next = self.pick(bytes, zero, |g| if left { g + 8 } else if g < 8 { 16 } else { g - 8 });
            let next = self.vcast(I64X2, next);
            let one = self.b.ins().iconst(I8, 1);
            let (main, carry) = if left {
                let c = self.b.ins().ushr(next, one);
                (self.b.ins().ishl(x, n), self.b.ins().ushr(c, back))
            } else {
                let c = self.b.ins().ishl(next, one);
                (self.b.ins().ushr(x, n), self.b.ins().ishl(c, back))
            };
            self.b.ins().bor(main, carry)
        };
        self.vset(d, r);
    }

    /// Elements of `from` bytes to half of that. `clamp` has the least and
    /// the most they can be, and whether they are signed.
    fn vpack(&mut self, d: usize, a: usize, b: usize, from: usize, clamp: Option<(i32, i32, bool)>) {
        let ty = if from == 2 { I16X8 } else { I32X4 };
        let mut v = [self.vget(a, ty), self.vget(b, ty)];
        let whole = v;
        if let Some((lo, hi, signed)) = clamp {
            let mut all = |n: i32| self.vword(if from == 2 { (n as u32 & 0xFFFF) * 0x1_0001 } else { n as u32 });
            let (lo, hi) = (all(lo), all(hi));
            let (lo, hi) = (self.vcast(ty, lo), self.vcast(ty, hi));
            v = v.map(|x| {
                if signed {
                    let x = self.b.ins().smin(x, hi);
                    self.b.ins().smax(x, lo)
                } else {
                    self.b.ins().umin(x, hi)
                }
            });
        }
        let [x, y] = v.map(|x| self.vcast(I8X16, x));
        let half = from / 2;
        let r = self.pick(x, y, |g| g / half * from + half + g % half);
        self.vset(d, r);
        if clamp.is_some() {
            let [p, q] = [0, 1].map(|k| self.b.ins().bxor(whole[k], v[k]));
            let diff = self.b.ins().bor(p, q);
            let zero = self.vword(0);
            self.vsat(diff, zero);
        }
    }

    /// The packs, by the bits 6 to 8 the opcode-4 ones have there.
    fn vpack_kind(&mut self, d: usize, a: usize, b: usize, kind: u32) {
        let from = if kind & 1 == 0 { 2 } else { 4 };
        let bits = 4 * from as u32;
        let most = (1i32 << bits) - 1;
        let clamp = match kind >> 1 {
            0 => None,
            1 => Some((0, most, false)),
            2 => Some((0, most, true)),
            _ => Some((-(1 << (bits - 1)), (1 << (bits - 1)) - 1, true)),
        };
        self.vpack(d, a, b, from, clamp);
    }

    fn vunpack(&mut self, d: usize, b: usize, from: usize, high: bool) {
        let x = self.vget(b, if from == 1 { I8X16 } else { I16X8 });
        let r = if high { self.b.ins().swiden_high(x) } else { self.b.ins().swiden_low(x) };
        self.vset(d, r);
    }

    // ---- Direct3D vertex formats (see xe_cpu::d3d) ---------------------

    /// Half floats in the low halves of words to floats.
    fn from_halves(&mut self, x: Value) -> Value {
        let (s, e, m) = (self.vword(0x8000), self.vword(0x7C00), self.vword(0x7FFF));
        let (sixteen, thirteen) = (self.b.ins().iconst(I32, 16), self.b.ins().iconst(I32, 13));
        let sign = self.b.ins().band(x, s);
        let sign = self.b.ins().ishl(sign, sixteen);
        let exp = self.b.ins().band(x, e);
        let zero = self.vword(0);
        let none = self.b.ins().icmp(IntCC::Equal, exp, zero);
        let v = self.b.ins().band(x, m);
        let v = self.b.ins().ishl(v, thirteen);
        let bias = self.vword(112 << 23);
        let v = self.b.ins().iadd(v, bias);
        let v = self.b.ins().band_not(v, none);
        self.b.ins().bor(v, sign)
    }

    /// Floats to half floats in the low halves of words.
    fn to_halves(&mut self, x: Value) -> Value {
        let (sixteen, thirteen) = (self.b.ins().iconst(I32, 16), self.b.ins().iconst(I32, 13));
        let s = self.vword(0x8000);
        let sign = self.b.ins().ushr(x, sixteen);
        let sign = self.b.ins().band(sign, s);
        let m = self.vword(0x7FFF_FFFF);
        let a = self.b.ins().band(x, m);
        let (most, least) = (self.vword(0x47FF_E000), self.vword(113 << 23));
        let big = self.b.ins().icmp(IntCC::SignedGreaterThan, a, most);
        let small = self.b.ins().icmp(IntCC::SignedLessThan, a, least);
        let bias = self.vword(112 << 23);
        let v = self.b.ins().isub(a, bias);
        let v = self.b.ins().ushr(v, thirteen);
        let v = self.b.ins().band_not(v, small);
        let full = self.vword(0x7FFF);
        let v = self.b.ins().bitselect(big, full, v);
        self.b.ins().bor(v, sign)
    }

    fn vunpack_d3d(&mut self, d: usize, b: usize, kind: u32) -> bool {
        const ONE: u32 = d3d::ONE;
        const THREE: u32 = d3d::THREE;
        let v = self.vget(b, I8X16);
        let zero = self.vbytes([0; 16]);
        // Two or four halves at the register's end, sign-extended.
        let halves = |t: &mut Self, two: bool| {
            let h = t.vcast(I16X8, v);
            let w = t.b.ins().swiden_low(h);
            if !two {
                return w;
            }
            let w = t.vcast(I8X16, w);
            let w = t.pick(w, zero, |g| g + 8);
            t.vcast(I32X4, w)
        };
        let r = match kind {
            d3d::COLOR => {
                let x = self.pick(v, zero, |g| if g % 4 == 3 { [13, 14, 15, 12][g / 4] } else { 16 });
                let (x, one) = (self.vcast(I32X4, x), self.vword(ONE));
                self.b.ins().bor(x, one)
            }
            d3d::SHORT2 | d3d::SHORT4 => {
                let two = kind == d3d::SHORT2;
                let s = halves(self, two);
                let from = self.vwords(if two { [THREE, THREE, 0, ONE] } else { [THREE; 4] });
                self.centred(s, from, [-0x8000i32 as u32; 4])
            }
            d3d::HALF2 | d3d::HALF4 => {
                let two = kind == d3d::HALF2;
                let h = halves(self, two);
                let f = self.from_halves(h);
                if two {
                    let one = self.vwords([0, 0, 0, ONE]);
                    self.b.ins().bor(f, one)
                } else {
                    f
                }
            }
            d3d::PACKED32 | d3d::PACKED64 => {
                let (n, top) = if kind == d3d::PACKED32 { (10, 2) } else { (20, 4) };
                let v = self.vcast(I64X2, v);
                let v = self.b.ins().extractlane(v, 0);
                let mut s = zero;
                s = self.vcast(I32X4, s);
                for k in 0..3 {
                    let x = self.b.ins().ishl_imm_u(v, 64 - n * (k as i64 + 1));
                    let x = self.b.ins().sshr_imm_u(x, 64 - n);
                    let x = self.b.ins().ireduce(I32, x);
                    s = self.b.ins().insertlane(s, x, 3 - k);
                }
                let x = self.b.ins().ushr_imm_u(v, 3 * n);
                let x = self.b.ins().band_imm_u(x, (1 << top) - 1);
                let x = self.b.ins().ireduce(I32, x);
                s = self.b.ins().insertlane(s, x, 0);
                let from = self.vwords([THREE, THREE, THREE, ONE]);
                let least = (-1i32 << (n - 1)) as u32;
                self.centred(s, from, [least, least, least, u32::MAX])
            }
            _ => return false,
        };
        self.vset(d, r);
        true
    }

    /// `from` + `s`, or a NaN where `s` is `least`.
    fn centred(&mut self, s: Value, from: Value, least: [u32; 4]) -> Value {
        let r = self.b.ins().iadd(s, from);
        let least = self.vwords(least);
        let odd = self.b.ins().icmp(IntCC::Equal, s, least);
        let nan = self.vword(d3d::QNAN);
        self.b.ins().bitselect(odd, nan, r)
    }

    fn vpack_d3d(&mut self, w: u32, d: usize, b: usize) -> bool {
        let (kind, size, shift) = (w >> 18 & 7, w >> 16 & 3, (w >> 6 & 3) as u8);
        // Bits for each element, element 0 first, and where they go.
        let (bits, at): ([u32; 4], [i64; 4]) = match kind {
            d3d::COLOR => ([8; 4], [16, 8, 0, 24]),
            d3d::SHORT2 | d3d::HALF2 => ([16, 16, 0, 0], [16, 0, 0, 0]),
            d3d::PACKED32 => ([10, 10, 10, 2], [0, 10, 20, 30]),
            d3d::SHORT4 | d3d::HALF4 => ([16; 4], [48, 32, 16, 0]),
            d3d::PACKED64 => ([20, 20, 20, 4], [0, 20, 40, 60]),
            _ => return false,
        };
        if size == 0 {
            return false;
        }
        let v = self.vget(b, I32X4);
        let v = if matches!(kind, d3d::HALF2 | d3d::HALF4) {
            self.to_halves(v)
        } else {
            let unsigned = |k: usize| kind == d3d::COLOR || k == 3 && matches!(kind, d3d::PACKED32 | d3d::PACKED64);
            let most = |k: usize| if bits[k] == 0 { 0 } else if unsigned(k) { (1 << bits[k]) - 1 } else { (1 << (bits[k] - 1)) - 1 };
            let hi = self.vwords(std::array::from_fn(|k| d3d::THREE + most(k)));
            let lo = self.vwords(std::array::from_fn(|k| if unsigned(k) { d3d::THREE } else { d3d::THREE - most(k) }));
            let [f, l, h] = [v, lo, hi].map(|x| self.vcast(F32X4, x));
            let fits = self.b.ins().fcmp(FloatCC::GreaterThanOrEqual, f, l);
            let over = self.b.ins().fcmp(FloatCC::GreaterThan, f, h);
            let x = self.b.ins().bitselect(fits, v, lo);
            self.b.ins().bitselect(over, hi, x)
        };
        let mut all = self.imm(0);
        for k in (0..4).filter(|&k| bits[k] != 0) {
            let x = self.b.ins().extractlane(v, 3 - k as u8);
            let x = self.b.ins().uextend(I64, x);
            let x = self.b.ins().band_imm_u(x, (1 << bits[k]) - 1);
            let x = self.b.ins().ishl_imm_u(x, at[k]);
            all = self.b.ins().bor(all, x);
        }
        let lo = self.b.ins().ireduce(I32, all);
        let hi = self.b.ins().ushr_imm_u(all, 32);
        let hi = self.b.ins().ireduce(I32, hi);
        let old = self.vget(d, I32X4);
        let r = match (size, shift) {
            (1, _) | (2, 3) => self.b.ins().insertlane(old, lo, shift),
            (3, 3) => self.b.ins().insertlane(old, hi, 0u8),
            _ => {
                let x = self.b.ins().insertlane(old, lo, shift);
                self.b.ins().insertlane(x, hi, shift + 1)
            }
        };
        self.vset(d, r);
        true
    }

    fn vfcmp(&mut self, d: usize, a: usize, b: usize, cc: FloatCC, rc: bool) {
        let (x, y) = (self.vfloat(a), self.vfloat(b));
        let r = self.b.ins().fcmp(cc, x, y);
        self.vmask(d, r, rc);
    }

    fn vicmp(&mut self, d: usize, a: usize, b: usize, ty: ir::Type, cc: IntCC, rc: bool) {
        let (x, y) = (self.vget(a, ty), self.vget(b, ty));
        let r = self.b.ins().icmp(cc, x, y);
        self.vmask(d, r, rc);
    }

    /// Store a comparison's result; `rc` reports all or none in CR6.
    fn vmask(&mut self, d: usize, r: Value, rc: bool) {
        self.vset(d, r);
        if rc {
            let r = self.vcast(I32X4, r);
            let any = self.b.ins().vany_true(r);
            let ones = self.vword(u32::MAX);
            let full = self.b.ins().icmp(IntCC::Equal, r, ones);
            let all = self.b.ins().vall_true(full);
            let (eight, two, zero) = (self.imm32(8), self.imm32(2), self.imm32(0));
            let c = self.b.ins().select(any, zero, two);
            let c = self.b.ins().select(all, eight, c);
            self.set(CR + 6, c);
        }
    }

    fn vperm(&mut self, d: usize, a: usize, b: usize, c: usize) {
        let (a, b, c) = (self.vget(a, I8X16), self.vget(b, I8X16), self.vget(c, I8X16));
        // Host lane of the pair b:a that each byte comes from.
        let m = self.vbytes([31; 16]);
        let k = self.b.ins().band(c, m);
        let k = self.b.ins().bxor(k, m);
        let n = self.vbytes([16; 16]);
        let ka = self.b.ins().isub(k, n);
        let (x, y) = (self.b.ins().swizzle(a, ka), self.b.ins().swizzle(b, k));
        let r = self.b.ins().bor(x, y);
        self.vset(d, r);
    }

    fn vsel(&mut self, d: usize, a: usize, b: usize, c: usize) {
        let (a, b, c) = (self.vget(a, I8X16), self.vget(b, I8X16), self.vget(c, I8X16));
        let r = self.b.ins().bitselect(c, b, a);
        self.vset(d, r);
    }

    fn vlogic(&mut self, d: usize, a: usize, b: usize, op: Logic) {
        let (x, y) = (self.vget(a, I32X4), self.vget(b, I32X4));
        let r = match op {
            Logic::And => self.b.ins().band(x, y),
            Logic::Andc => self.b.ins().band_not(x, y),
            Logic::Nor => {
                let r = self.b.ins().bor(x, y);
                self.b.ins().bnot(r)
            }
            Logic::Or if a == b => x,
            Logic::Or => self.b.ins().bor(x, y),
            Logic::Xor => self.b.ins().bxor(x, y),
        };
        self.vset(d, r);
    }

    /// Word shifts by each element's own amount.
    fn vshift(&mut self, d: usize, a: usize, b: usize, op: u32) {
        let (x, y) = (self.vget(a, I32X4), self.vget(b, I32X4));
        let mut r = x;
        for k in 0..4 {
            let (v, n) = (self.b.ins().extractlane(x, k), self.b.ins().extractlane(y, k));
            let v = match op {
                0 => self.b.ins().rotl(v, n),
                1 => self.b.ins().ishl(v, n),
                2 => self.b.ins().sshr(v, n),
                _ => self.b.ins().ushr(v, n),
            };
            r = self.b.ins().insertlane(r, v, k);
        }
        self.vset(d, r);
    }

    // ---- decoding ------------------------------------------------------

    /// The opcode-31 vector loads and stores. False if `x` is not one.
    pub(crate) fn op31_vmx(&mut self, i: Insn, x: u32) -> bool {
        if !self.input.mode.vmx() {
            return false;
        }
        let kind = match x {
            6 => Mem::Lvsl,
            38 => Mem::Lvsr,
            71 => Mem::Lvewx,
            103 | 359 => Mem::Lvx,
            199 => Mem::Stvewx,
            231 | 487 => Mem::Stvx,
            519 | 775 => Mem::Lvlx,
            551 | 807 => Mem::Lvrx,
            647 | 903 => Mem::Stvlx,
            679 | 935 => Mem::Stvrx,
            _ => return false,
        };
        self.vmem(i, kind, i.rt());
        true
    }

    /// Opcodes 4, 5 and 6.
    pub(crate) fn vmx(&mut self, i: Insn) -> bool {
        if !self.input.mode.vmx() {
            return false;
        }
        match i.opcd() {
            4 => self.op4(i),
            5 => self.op5(i.0),
            _ => self.op6(i.0),
        }
    }

    fn op4(&mut self, i: Insn) -> bool {
        let w = i.0;
        if w & 0x10 != 0 {
            self.vsldoi(vd128(w), va128(w), vb128(w), (w >> 6 & 15) as usize);
            return true;
        }
        if w & 0x30 == 0 && w & 3 == 3 {
            let kind = match w & 0x7F3 {
                0x003 => Mem::Lvsl,
                0x043 => Mem::Lvsr,
                0x083 => Mem::Lvewx,
                0x0C3 | 0x2C3 => Mem::Lvx,
                0x183 => Mem::Stvewx,
                0x1C3 | 0x3C3 => Mem::Stvx,
                0x403 | 0x603 => Mem::Lvlx,
                0x443 | 0x643 => Mem::Lvrx,
                0x503 | 0x703 => Mem::Stvlx,
                0x543 | 0x743 => Mem::Stvrx,
                _ => return false,
            };
            self.vmem(i, kind, vd128(w));
            return true;
        }
        let (d, a, b, c) = (i.rt(), i.ra(), i.rb(), i.rc_reg());
        if w & 0x30 == 0x20 {
            match w & 0x3F {
                42 => self.vsel(d, a, b, c),
                43 => self.vperm(d, a, b, c),
                44 => self.vsldoi(d, a, b, (w >> 6 & 15) as usize),
                46 => self.vmadd(d, a, c, b, false),
                47 => self.vmadd(d, a, c, b, true),
                _ => return false,
            }
            return true;
        }
        if w & 0x3F == 6 {
            let rc = w & 0x400 != 0;
            let (eq, ugt, sgt) = (IntCC::Equal, IntCC::UnsignedGreaterThan, IntCC::SignedGreaterThan);
            match w & 0x3FF {
                6 => self.vicmp(d, a, b, I8X16, eq, rc),
                70 => self.vicmp(d, a, b, I16X8, eq, rc),
                134 => self.vicmp(d, a, b, I32X4, eq, rc),
                518 => self.vicmp(d, a, b, I8X16, ugt, rc),
                582 => self.vicmp(d, a, b, I16X8, ugt, rc),
                646 => self.vicmp(d, a, b, I32X4, ugt, rc),
                774 => self.vicmp(d, a, b, I8X16, sgt, rc),
                838 => self.vicmp(d, a, b, I16X8, sgt, rc),
                902 => self.vicmp(d, a, b, I32X4, sgt, rc),
                198 => self.vfcmp(d, a, b, FloatCC::Equal, rc),
                454 => self.vfcmp(d, a, b, FloatCC::GreaterThanOrEqual, rc),
                710 => self.vfcmp(d, a, b, FloatCC::GreaterThan, rc),
                _ => return false,
            }
            return true;
        }
        let xo = w & 0x7FF;
        // Bits 6 and 7 of most opcodes give the element size.
        let (ty, size) = match xo >> 6 & 3 {
            0 => (I8X16, 1),
            1 => (I16X8, 2),
            _ => (I32X4, 4),
        };
        match xo {
            0 | 64 | 128 | 1024 | 1088 | 1152 | 2 | 66 | 130 | 258 | 322 | 386 | 514 | 578 | 642 | 770 | 834 | 898 => {
                let (x, y) = (self.vget(a, ty), self.vget(b, ty));
                let r = match xo & !0xC0 {
                    0 => self.b.ins().iadd(x, y),
                    1024 => self.b.ins().isub(x, y),
                    2 => self.b.ins().umax(x, y),
                    258 => self.b.ins().smax(x, y),
                    514 => self.b.ins().umin(x, y),
                    _ => self.b.ins().smin(x, y),
                };
                self.vset(d, r);
            }
            132 => self.vshift(d, a, b, 0),
            388 => self.vshift(d, a, b, 1),
            900 => self.vshift(d, a, b, 2),
            644 => self.vshift(d, a, b, 3),
            1028 => self.vlogic(d, a, b, Logic::And),
            1092 => self.vlogic(d, a, b, Logic::Andc),
            1156 => self.vlogic(d, a, b, Logic::Or),
            1220 => self.vlogic(d, a, b, Logic::Xor),
            1284 => self.vlogic(d, a, b, Logic::Nor),
            12 | 76 | 140 | 268 | 332 | 396 => {
                let r = self.merge(a, b, size, xo < 256);
                self.vset(d, r);
            }
            524 | 588 | 652 => {
                let r = self.splat(b, size, a);
                self.vset(d, r);
            }
            780 | 844 | 908 => {
                let v = ((a as i32) << 27 >> 27) as u32;
                let v = self.vword(match size {
                    1 => (v & 0xFF) * 0x0101_0101,
                    2 => (v & 0xFFFF) * 0x1_0001,
                    _ => v,
                });
                self.vset(d, v);
            }
            10 | 74 => {
                let (x, y) = (self.vfloat(a), self.vfloat(b));
                let r = if xo == 10 { self.b.ins().fadd(x, y) } else { self.b.ins().fsub(x, y) };
                self.vfinish(d, r);
            }
            1034 => self.vminmax(d, a, b, true),
            1098 => self.vminmax(d, a, b, false),
            266 => self.vestimate(d, b, false),
            330 => self.vestimate(d, b, true),
            522 => self.vround(d, b, 1),
            586 => self.vround(d, b, 3),
            650 => self.vround(d, b, 2),
            714 => self.vround(d, b, 0),
            778 => self.vfrom_int(d, b, a as u32, false),
            842 => self.vfrom_int(d, b, a as u32, true),
            970 => self.vto_int(d, b, a as u32, true),
            906 => self.vto_int(d, b, a as u32, false),
            512 | 576 => self.vadd_saturating(d, a, b, ty, false, false),
            768 | 832 => self.vadd_saturating(d, a, b, ty, true, false),
            1536 | 1600 => self.vadd_saturating(d, a, b, ty, false, true),
            1792 | 1856 => self.vadd_saturating(d, a, b, ty, true, true),
            640 => self.vadd_words(d, a, b, false),
            1664 => self.vadd_words(d, a, b, true),
            1026 | 1090 => {
                let (x, y) = (self.vget(a, ty), self.vget(b, ty));
                let r = self.b.ins().avg_round(x, y);
                self.vset(d, r);
            }
            452 => self.vshift_all(d, a, b, false, true),
            708 => self.vshift_all(d, a, b, false, false),
            1036 => self.vshift_all(d, a, b, true, true),
            1100 => self.vshift_all(d, a, b, true, false),
            14 | 78 | 142 | 206 | 270 | 334 | 398 | 462 => self.vpack_kind(d, a, b, xo >> 6),
            526 | 590 | 654 | 718 => self.vunpack(d, b, 1 + (xo >> 6 & 1) as usize, xo & 128 == 0),
            _ => return false,
        }
        true
    }

    fn vsldoi(&mut self, d: usize, a: usize, b: usize, sh: usize) {
        let (x, y) = (self.vget(a, I8X16), self.vget(b, I8X16));
        let r = self.pick(x, y, |g| g + sh);
        self.vset(d, r);
    }

    fn op5(&mut self, w: u32) -> bool {
        let (d, a, b) = (vd128(w), va128(w), vb128(w));
        if w & 0x210 == 0 {
            self.vperm(d, a, b, (w >> 6 & 7) as usize);
            return true;
        }
        match w & 0x3D0 {
            0x010 | 0x050 | 0x090 => {
                let (x, y) = (self.vfloat(a), self.vfloat(b));
                let r = match w & 0x3D0 {
                    0x010 => self.b.ins().fadd(x, y),
                    0x050 => self.b.ins().fsub(x, y),
                    _ => self.b.ins().fmul(x, y),
                };
                self.vfinish(d, r);
            }
            0x0D0 => self.vmadd(d, a, b, d, false),
            0x110 => self.vmadd(d, a, d, b, false),
            0x150 => self.vmadd(d, a, b, d, true),
            0x190 => self.vdot(d, a, b, 3),
            0x1D0 => self.vdot(d, a, b, 4),
            0x210 => self.vlogic(d, a, b, Logic::And),
            0x250 => self.vlogic(d, a, b, Logic::Andc),
            0x290 => self.vlogic(d, a, b, Logic::Nor),
            0x2D0 => self.vlogic(d, a, b, Logic::Or),
            0x310 => self.vlogic(d, a, b, Logic::Xor),
            0x350 => self.vsel(d, a, b, d),
            0x390 => self.vshift_all(d, a, b, true, true),
            0x3D0 => self.vshift_all(d, a, b, true, false),
            0x200 => self.vpack_kind(d, a, b, 6),
            0x240 => self.vpack_kind(d, a, b, 4),
            0x280 => self.vpack_kind(d, a, b, 7),
            0x2C0 => self.vpack_kind(d, a, b, 5),
            0x300 => self.vpack_kind(d, a, b, 0),
            0x340 => self.vpack_kind(d, a, b, 2),
            0x380 => self.vpack_kind(d, a, b, 1),
            0x3C0 => self.vpack_kind(d, a, b, 3),
            _ => return false,
        }
        true
    }

    fn op6(&mut self, w: u32) -> bool {
        let (d, a, b) = (vd128(w), va128(w), vb128(w));
        let imm = w >> 16 & 31;
        if w & 0x230 == 0x230 {
            match w & 0x7F0 {
                0x230 => self.vto_int(d, b, imm, true),
                0x270 => self.vto_int(d, b, imm, false),
                0x7F0 => return self.vunpack_d3d(d, b, imm >> 2),
                0x2B0 => self.vfrom_int(d, b, imm, true),
                0x2F0 => self.vfrom_int(d, b, imm, false),
                0x330 | 0x370 | 0x3B0 | 0x3F0 => self.vround(d, b, w >> 6 & 3),
                0x630 => self.vestimate(d, b, false),
                0x670 => self.vestimate(d, b, true),
                0x730 => {
                    let r = self.splat(b, 4, imm as usize & 3);
                    self.vset(d, r);
                }
                0x770 => {
                    let v = self.vword(((imm as i32) << 27 >> 27) as u32);
                    self.vset(d, v);
                }
                _ => return false,
            }
            return true;
        }
        if w & 0x10 != 0 {
            if w & 0x200 == 0 {
                match w & 0x3D0 {
                    0x050 => self.vshift(d, a, b, 0),
                    0x0D0 => self.vshift(d, a, b, 1),
                    0x150 => self.vshift(d, a, b, 2),
                    0x1D0 => self.vshift(d, a, b, 3),
                    _ => return false,
                }
            } else if w & 0x630 == 0x210 {
                let p = (imm | (w >> 6 & 7) << 5) as usize;
                let v = self.vget(b, I8X16);
                let r = self.pick(v, v, |g| 4 * (p >> (6 - 2 * (g / 4)) & 3) + g % 4);
                self.vset(d, r);
            } else if w & 0x730 == 0x710 {
                let z = (w >> 6 & 3) as usize;
                let (old, v) = (self.vget(d, I8X16), self.vget(b, I8X16));
                let r = self.pick(old, v, |g| if imm & (8 >> (g / 4)) != 0 { 16 + (g + 4 * z) % 16 } else { g });
                self.vset(d, r);
            } else {
                return w & 0x730 == 0x610 && self.vpack_d3d(w, d, b);
            }
            return true;
        }
        let rc = w & 0x40 != 0;
        match w & 0x3C0 {
            0x000 | 0x040 => self.vfcmp(d, a, b, FloatCC::Equal, rc),
            0x080 | 0x0C0 => self.vfcmp(d, a, b, FloatCC::GreaterThanOrEqual, rc),
            0x100 | 0x140 => self.vfcmp(d, a, b, FloatCC::GreaterThan, rc),
            0x200 | 0x240 => self.vicmp(d, a, b, I32X4, IntCC::Equal, rc),
            0x280 => self.vminmax(d, a, b, true),
            0x2C0 => self.vminmax(d, a, b, false),
            0x380 | 0x3C0 => self.vunpack(d, b, if w & 0x420 == 0x420 { 2 } else { 1 }, w & 0x40 == 0),
            0x300 | 0x340 => {
                let r = self.merge(a, b, 4, w & 0x40 == 0);
                self.vset(d, r);
            }
            _ => return false,
        }
        true
    }

    // ---- 16-byte accesses ----------------------------------------------

    /// The aligned 16 bytes around `ea`, as a register holds them.
    fn vload(&mut self, ea: Value) -> Value {
        let ea = self.b.ins().band_imm_s(ea, -16);
        let v = self.load_quad(ea);
        self.pick(v, v, |g| 15 - g)
    }

    fn vstore(&mut self, ea: Value, v: Value) {
        let ea = self.b.ins().band_imm_s(ea, -16);
        let v = self.pick(v, v, |g| 15 - g);
        self.store_quad(ea, v);
    }
}

#[derive(Clone, Copy)]
enum Logic {
    And,
    Andc,
    Nor,
    Or,
    Xor,
}

