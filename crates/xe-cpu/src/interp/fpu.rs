//! Scalar floating point: primary opcodes 59 (single) and 63 (double).
//!
//! Arithmetic runs on the host's IEEE doubles. The FPSCR keeps its sticky
//! exception bits, the result class (FPRF) and the summary bits. Tradeoffs:
//! inexact results do not set XX/FR/FI, single-precision fused operations
//! round to double first, and enabled-exception traps are not raised: the
//! kernel runs with them masked.

use super::round::{Op, Rounded};
use super::{R, program, srr1};
use crate::insn::Insn;
use crate::state::Thread;

/// FPSCR bits, MSB-first as the architecture numbers them.
#[allow(dead_code)]
pub mod fpscr {
    pub const FX: u32 = 1 << 31;
    pub const FEX: u32 = 1 << 30;
    pub const VX: u32 = 1 << 29;
    pub const OX: u32 = 1 << 28;
    pub const UX: u32 = 1 << 27;
    pub const ZX: u32 = 1 << 26;
    pub const XX: u32 = 1 << 25;
    pub const VXSNAN: u32 = 1 << 24;
    pub const VXISI: u32 = 1 << 23;
    pub const VXIDI: u32 = 1 << 22;
    pub const VXZDZ: u32 = 1 << 21;
    pub const VXIMZ: u32 = 1 << 20;
    pub const VXVC: u32 = 1 << 19;
    pub const FR: u32 = 1 << 18;
    pub const FI: u32 = 1 << 17;
    pub const FPRF: u32 = 0x1F << 12;
    pub const VXSOFT: u32 = 1 << 10;
    pub const VXSQRT: u32 = 1 << 9;
    pub const VXCVI: u32 = 1 << 8;
    pub const VE: u32 = 1 << 7;
    pub const OE: u32 = 1 << 6;
    pub const UE: u32 = 1 << 5;
    pub const ZE: u32 = 1 << 4;
    pub const XE: u32 = 1 << 3;
    pub const NI: u32 = 1 << 2;
    pub const RN: u32 = 3;
    /// Every invalid-operation cause.
    pub const VX_ALL: u32 = VXSNAN | VXISI | VXIDI | VXZDZ | VXIMZ | VXVC | VXSOFT | VXSQRT | VXCVI;
    /// Exception bits that are sticky (cleared only by software).
    pub const STICKY: u32 = FX | OX | UX | ZX | XX | VX_ALL;
}

const QNAN: u64 = 0x7FF8_0000_0000_0000;
const QUIET: u64 = 0x0008_0000_0000_0000;

fn is_nan(d: u64) -> bool {
    d & 0x7FF0_0000_0000_0000 == 0x7FF0_0000_0000_0000 && d & 0x000F_FFFF_FFFF_FFFF != 0
}

fn is_snan(d: u64) -> bool {
    is_nan(d) && d & QUIET == 0
}

fn is_inf(d: u64) -> bool {
    d & 0x7FFF_FFFF_FFFF_FFFF == 0x7FF0_0000_0000_0000
}

fn is_zero(d: u64) -> bool {
    d & 0x7FFF_FFFF_FFFF_FFFF == 0
}

/// FPRF code (C, FL, FG, FE, FU) for a double.
fn class(d: u64) -> u32 {
    let neg = d >> 63 != 0;
    let exp = (d >> 52) & 0x7FF;
    let frac = d & 0x000F_FFFF_FFFF_FFFF;
    match (exp, frac) {
        (0x7FF, f) if f != 0 => 0x11,
        (0x7FF, _) => {
            if neg {
                0x09
            } else {
                0x05
            }
        }
        (0, 0) => {
            if neg {
                0x12
            } else {
                0x02
            }
        }
        (0, _) => {
            if neg {
                0x18
            } else {
                0x14
            }
        }
        _ => {
            if neg {
                0x08
            } else {
                0x04
            }
        }
    }
}

/// A NaN as a single holds it: only the payload's top bits stay.
fn single_nan(d: u64) -> u64 {
    d & 0xFFFF_FFFF_E000_0000
}

impl Thread {
    /// Set FPSCR exception bits, raising FX for any that were clear.
    fn fp_raise(&mut self, bits: u32) {
        if bits & !self.fpscr & fpscr::STICKY != 0 {
            self.fpscr |= fpscr::FX;
        }
        self.fpscr |= bits;
        self.fp_summary();
    }

    /// Recompute the VX and FEX summaries.
    fn fp_summary(&mut self) {
        use fpscr::*;
        let f = self.fpscr;
        let vx = if f & VX_ALL != 0 { VX } else { 0 };
        let fex = if (vx != 0 && f & VE != 0)
            || (f & OX != 0 && f & OE != 0)
            || (f & UX != 0 && f & UE != 0)
            || (f & ZX != 0 && f & ZE != 0)
            || (f & XX != 0 && f & XE != 0)
        {
            FEX
        } else {
            0
        };
        self.fpscr = (f & !(VX | FEX)) | vx | fex;
    }

    fn set_fprf(&mut self, d: u64) {
        self.fpscr = (self.fpscr & !(fpscr::FPRF | fpscr::FR | fpscr::FI)) | (class(d) << 12);
    }

    /// CR1 from FX, FEX, VX, OX.
    fn fp_record(&mut self, i: Insn) {
        if i.rc() {
            self.set_cr_field(1, self.fpscr >> 28);
        }
    }

    /// Result of an operation with NaN operands, in the architecture's
    /// priority order; flags signalling NaNs.
    fn nan_result(&mut self, ops: &[u64]) -> Option<u64> {
        if ops.iter().any(|&d| is_snan(d)) {
            self.fp_raise(fpscr::VXSNAN);
        }
        ops.iter().find(|&&d| is_nan(d)).map(|&d| d | QUIET)
    }

    /// Finish an arithmetic result: single rounding, FPRF, overflow and
    /// underflow flags. `finite`: every operand was finite and no divisor
    /// was zero, so an infinite result means overflow.
    fn fp_result(&mut self, i: Insn, frt: usize, r: Rounded, single: bool, finite: bool) {
        let Rounded { value: mut f, mut overflow } = r;
        if f.is_nan() {
            // A NaN made here (not propagated) is the default quiet NaN;
            // hosts disagree on its sign.
            f = f64::from_bits(QNAN);
        } else if single {
            let r = self.fp_op(Op::ToSingle(f));
            f = r.value;
            overflow |= r.overflow;
        }
        let d = f.to_bits();
        if (f.is_infinite() || overflow) && finite {
            self.fp_raise(fpscr::OX | fpscr::XX);
        }
        if f != 0.0 && f.is_finite() && f.abs() < if single { f32::MIN_POSITIVE as f64 } else { f64::MIN_POSITIVE } {
            self.fp_raise(fpscr::UX);
        }
        self.fpr[frt] = d;
        self.set_fprf(d);
        self.fp_record(i);
    }

    /// Do one operation in the FPSCR's rounding mode.
    fn fp_op(&self, op: Op) -> Rounded {
        op.round(self.fpscr & fpscr::RN)
    }

    /// Store a propagated or default NaN result.
    fn fp_nan(&mut self, i: Insn, frt: usize, d: u64, single: bool) {
        let d = if single { single_nan(d) } else { d };
        self.fpr[frt] = d;
        self.set_fprf(d);
        self.fp_record(i);
    }

    pub(super) fn op59_63(&mut self, i: Insn) -> R<()> {
        self.fp_check()?;
        let single = i.opcd() == 59;
        let (frt, fa, fb, fc) = (i.rt(), i.ra(), i.rb(), i.rc_reg());
        let xo5 = (i.0 >> 1) & 31;
        if xo5 >= 16 {
            return self.fp_aform(i, xo5, single, frt, fa, fb, fc);
        }
        if single {
            return Err(program(srr1::ILLEGAL));
        }
        let b = self.fpr[fb];
        match i.xo10() {
            0 | 32 => {
                // fcmpu, fcmpo
                let a = self.fpr[fa];
                let (fa_, fb_) = (f64::from_bits(a), f64::from_bits(b));
                let c = if is_nan(a) || is_nan(b) {
                    1
                } else if fa_ < fb_ {
                    8
                } else if fa_ > fb_ {
                    4
                } else {
                    2
                };
                if is_snan(a) || is_snan(b) {
                    let mut bits = fpscr::VXSNAN;
                    if i.xo10() == 32 && self.fpscr & fpscr::VE == 0 {
                        bits |= fpscr::VXVC;
                    }
                    self.fp_raise(bits);
                } else if i.xo10() == 32 && (is_nan(a) || is_nan(b)) {
                    self.fp_raise(fpscr::VXVC);
                }
                self.fpscr = (self.fpscr & !(0xF << 12)) | (c << 12);
                self.set_cr_field(i.crfd(), c);
            }
            12 => {
                // frsp
                if let Some(n) = self.nan_result(&[b]) {
                    self.fp_nan(i, frt, n, true);
                } else {
                    self.fp_result(i, frt, Rounded { value: f64::from_bits(b), overflow: false }, true, !is_inf(b));
                }
            }
            14 | 15 | 814 | 815 => {
                // fctiw, fctiwz, fctid, fctidz
                let x = i.xo10();
                let word = x < 100;
                let mode = if x & 1 != 0 { 1 } else { self.fpscr & fpscr::RN };
                let f = f64::from_bits(b);
                let r = match mode {
                    0 => f.round_ties_even(),
                    1 => f.trunc(),
                    2 => f.ceil(),
                    _ => f.floor(),
                };
                let (lo, hi) = if word { (i32::MIN as f64, i32::MAX as f64) } else { (i64::MIN as f64, 9.223_372_036_854_776e18) };
                let v: u64 = if is_nan(b) {
                    self.fp_raise(fpscr::VXCVI | if is_snan(b) { fpscr::VXSNAN } else { 0 });
                    if word { 0x8000_0000 } else { 1 << 63 }
                } else if r > hi || (!word && r >= hi) {
                    self.fp_raise(fpscr::VXCVI);
                    if word { 0x7FFF_FFFF } else { i64::MAX as u64 }
                } else if r < lo {
                    self.fp_raise(fpscr::VXCVI);
                    if word { 0x8000_0000 } else { 1 << 63 }
                } else {
                    if r != f {
                        self.fp_raise(fpscr::XX);
                    }
                    if word { r as i32 as u32 as u64 } else { r as i64 as u64 }
                };
                self.fpr[frt] = v;
                self.fpscr &= !(fpscr::FPRF | fpscr::FR | fpscr::FI);
                self.fp_record(i);
            }
            846 => {
                // fcfid
                let r = self.fp_op(Op::FromInt(b as i64));
                self.fp_result(i, frt, r, false, true);
            }
            40 => {
                self.fpr[frt] = b ^ (1 << 63); // fneg
                self.fp_record(i);
            }
            72 => {
                self.fpr[frt] = b; // fmr
                self.fp_record(i);
            }
            136 => {
                self.fpr[frt] = b | (1 << 63); // fnabs
                self.fp_record(i);
            }
            264 => {
                self.fpr[frt] = b & !(1 << 63); // fabs
                self.fp_record(i);
            }
            583 => {
                // mffs
                self.fpr[frt] = self.fpscr as u64;
                self.fp_record(i);
            }
            711 => {
                // mtfsf: FM selects 4-bit fields, field 0 the most significant.
                let fm = (i.0 >> 17) & 0xFF;
                let mut mask = 0u32;
                for f in 0..8 {
                    if fm & (0x80 >> f) != 0 {
                        mask |= 0xF000_0000 >> (4 * f);
                    }
                }
                let v = b as u32;
                let old = self.fpscr;
                self.fpscr = (old & !mask) | (v & mask);
                if (self.fpscr & !old) & fpscr::STICKY & !fpscr::FX != 0 && mask & fpscr::FX == 0 {
                    self.fpscr |= fpscr::FX;
                }
                self.fp_summary();
                self.fp_record(i);
            }
            134 => {
                // mtfsfi
                let f = i.crfd();
                let imm = (i.0 >> 12) & 0xF;
                let sh = 28 - 4 * f;
                self.fpscr = (self.fpscr & !(0xF << sh)) | (imm << sh);
                self.fp_summary();
                self.fp_record(i);
            }
            38 | 70 => {
                // mtfsb1, mtfsb0
                let bt = i.rt() as u32;
                let bit = 1u32 << (31 - bt);
                if bit & (fpscr::FEX | fpscr::VX) == 0 {
                    if i.xo10() == 38 {
                        self.fp_raise(bit);
                    } else {
                        self.fpscr &= !bit;
                        self.fp_summary();
                    }
                }
                self.fp_record(i);
            }
            64 => {
                // mcrfs
                let s = i.crfs();
                let sh = 28 - 4 * s;
                let v = (self.fpscr >> sh) & 0xF;
                self.set_cr_field(i.crfd(), v);
                let clear = (0xF << sh) & (fpscr::STICKY & !fpscr::VX);
                self.fpscr &= !clear;
                self.fp_summary();
            }
            _ => return Err(program(srr1::ILLEGAL)),
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn fp_aform(&mut self, i: Insn, xo: u32, single: bool, frt: usize, fa: usize, fb: usize, fc: usize) -> R<()> {
        let (a, b, c) = (self.fpr[fa], self.fpr[fb], self.fpr[fc]);
        let (x, y, z) = (f64::from_bits(a), f64::from_bits(b), f64::from_bits(c));
        match xo {
            18 => {
                // fdiv
                if let Some(n) = self.nan_result(&[a, b]) {
                    return {
                        self.fp_nan(i, frt, n, single);
                        Ok(())
                    };
                }
                if is_inf(a) && is_inf(b) {
                    self.fp_raise(fpscr::VXIDI);
                } else if is_zero(a) && is_zero(b) {
                    self.fp_raise(fpscr::VXZDZ);
                } else if is_zero(b) {
                    self.fp_raise(fpscr::ZX);
                }
                self.fp_result(i, frt, self.fp_op(Op::Div(x, y)), single, x.is_finite() && !is_zero(b));
            }
            20 | 21 => {
                // fsub, fadd
                if let Some(n) = self.nan_result(&[a, b]) {
                    return {
                        self.fp_nan(i, frt, n, single);
                        Ok(())
                    };
                }
                let y = if xo == 20 { -y } else { y };
                if x.is_infinite() && y.is_infinite() && x.signum() != y.signum() {
                    self.fp_raise(fpscr::VXISI);
                }
                self.fp_result(i, frt, self.fp_op(Op::Add(x, y)), single, x.is_finite() && y.is_finite());
            }
            22 => {
                // fsqrt
                if let Some(n) = self.nan_result(&[b]) {
                    return {
                        self.fp_nan(i, frt, n, single);
                        Ok(())
                    };
                }
                if y < 0.0 {
                    self.fp_raise(fpscr::VXSQRT);
                }
                self.fp_result(i, frt, self.fp_op(Op::Sqrt(y)), single, false);
            }
            23 => {
                // fsel: no exceptions, no FPRF.
                self.fpr[frt] = if !is_nan(a) && x >= 0.0 { c } else { b };
                self.fp_record(i);
            }
            24 => {
                // fre(s): estimate, computed exactly
                if let Some(n) = self.nan_result(&[b]) {
                    return {
                        self.fp_nan(i, frt, n, single);
                        Ok(())
                    };
                }
                if is_zero(b) {
                    self.fp_raise(fpscr::ZX);
                }
                self.fp_result(i, frt, self.fp_op(Op::Div(1.0, y)), single, !is_zero(b));
            }
            25 => {
                // fmul: frA * frC
                if let Some(n) = self.nan_result(&[a, c]) {
                    return {
                        self.fp_nan(i, frt, n, single);
                        Ok(())
                    };
                }
                if (is_inf(a) && is_zero(c)) || (is_zero(a) && is_inf(c)) {
                    self.fp_raise(fpscr::VXIMZ);
                }
                self.fp_result(i, frt, self.fp_op(Op::Mul(x, z)), single, x.is_finite() && z.is_finite());
            }
            26 => {
                // frsqrte
                if let Some(n) = self.nan_result(&[b]) {
                    return {
                        self.fp_nan(i, frt, n, single);
                        Ok(())
                    };
                }
                if y < 0.0 {
                    self.fp_raise(fpscr::VXSQRT);
                } else if is_zero(b) {
                    self.fp_raise(fpscr::ZX);
                }
                self.fp_result(i, frt, Rounded { value: 1.0 / y.sqrt(), overflow: false }, single, false);
            }
            28..=31 => {
                // fmsub, fmadd, fnmsub, fnmadd: frA * frC +/- frB
                if let Some(n) = self.nan_result(&[a, b, c]) {
                    return {
                        self.fp_nan(i, frt, n, single);
                        Ok(())
                    };
                }
                let sub = xo == 28 || xo == 30;
                let neg = xo >= 30;
                let addend = if sub { -y } else { y };
                if (is_inf(a) && is_zero(c)) || (is_zero(a) && is_inf(c)) {
                    self.fp_raise(fpscr::VXIMZ);
                } else {
                    let p = x * z;
                    if p.is_infinite() && addend.is_infinite() && p.signum() != addend.signum() {
                        self.fp_raise(fpscr::VXISI);
                    }
                }
                let mut r = self.fp_op(Op::MulAdd(x, z, addend));
                if single {
                    // Round to single before negating, as the hardware does.
                    let s = self.fp_op(Op::ToSingle(r.value));
                    r = Rounded { value: s.value, overflow: r.overflow || s.overflow };
                }
                if neg {
                    r.value = -r.value;
                }
                self.fp_result(i, frt, r, single, x.is_finite() && y.is_finite() && z.is_finite());
            }
            _ => return Err(program(srr1::ILLEGAL)),
        }
        Ok(())
    }
}
