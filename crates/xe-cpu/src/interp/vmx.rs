//! The vector unit: AltiVec-style VMX (opcode 4 and the opcode-31
//! loads/stores) and the Xenon's VMX128 extension (opcodes 4, 5 and 6),
//! which widens the register file to 128 entries and adds Direct3D-
//! oriented operations.
//!
//! Registers are u128 with element 0 in the most significant bits, the
//! way the architecture numbers elements. Floating point follows the
//! non-Java mode the console runs in when VSCR[NJ] is set: denormal
//! inputs and results become zero.
//!
//! How the VMX128 instructions are encoded follows powerpc-rs
//! (<https://github.com/encounter/powerpc-rs>).

use super::{Exc, R, d3d, program, srr1, vector};
use crate::bus::Bus;
use crate::insn::Insn;
use crate::state::{Thread, msr};

const NJ: u32 = 0x1_0000;
const SAT: u32 = 1;
const QNAN32: u32 = 0x7FC0_0000;

// ---- element views ------------------------------------------------------

fn bytes(v: u128) -> [u8; 16] {
    v.to_be_bytes()
}
fn from_bytes(b: [u8; 16]) -> u128 {
    u128::from_be_bytes(b)
}
fn halves(v: u128) -> [u16; 8] {
    std::array::from_fn(|i| (v >> (112 - 16 * i)) as u16)
}
fn from_halves(h: [u16; 8]) -> u128 {
    h.iter().fold(0u128, |a, &x| (a << 16) | x as u128)
}
pub(super) fn words(v: u128) -> [u32; 4] {
    std::array::from_fn(|i| (v >> (96 - 32 * i)) as u32)
}
pub(super) fn from_words(w: [u32; 4]) -> u128 {
    w.iter().fold(0u128, |a, &x| (a << 32) | x as u128)
}

fn map_b(a: u128, b: u128, mut f: impl FnMut(u8, u8) -> u8) -> u128 {
    let (a, b) = (bytes(a), bytes(b));
    from_bytes(std::array::from_fn(|i| f(a[i], b[i])))
}
fn map_h(a: u128, b: u128, mut f: impl FnMut(u16, u16) -> u16) -> u128 {
    let (a, b) = (halves(a), halves(b));
    from_halves(std::array::from_fn(|i| f(a[i], b[i])))
}
fn map_w(a: u128, b: u128, mut f: impl FnMut(u32, u32) -> u32) -> u128 {
    let (a, b) = (words(a), words(b));
    from_words(std::array::from_fn(|i| f(a[i], b[i])))
}

fn mask_b(c: bool) -> u8 {
    if c { 0xFF } else { 0 }
}
fn mask_h(c: bool) -> u16 {
    if c { 0xFFFF } else { 0 }
}
fn mask_w(c: bool) -> u32 {
    if c { u32::MAX } else { 0 }
}

/// Saturating narrowing, reporting whether it clipped.
fn sat(v: i64, lo: i64, hi: i64, flag: &mut bool) -> i64 {
    if v < lo {
        *flag = true;
        lo
    } else if v > hi {
        *flag = true;
        hi
    } else {
        v
    }
}

/// Maximum and minimum with +0 above -0.
fn fmax(f: [f32; 2]) -> f32 {
    if f[0] > f[1] || (f[0] == f[1] && f[1].is_sign_negative()) { f[0] } else { f[1] }
}
fn fmin(f: [f32; 2]) -> f32 {
    if f[0] < f[1] || (f[0] == f[1] && f[0].is_sign_negative()) { f[0] } else { f[1] }
}

fn is_nan32(w: u32) -> bool {
    w & 0x7F80_0000 == 0x7F80_0000 && w & 0x7F_FFFF != 0
}

/// Concatenate a||b and take 16 bytes starting at `sh`.
fn shift_concat(a: u128, b: u128, sh: usize) -> u128 {
    let (a, b) = (bytes(a), bytes(b));
    from_bytes(std::array::from_fn(|i| if i + sh < 16 { a[i + sh] } else { b[i + sh - 16] }))
}

fn perm(a: u128, b: u128, c: u128) -> u128 {
    let (a, b, c) = (bytes(a), bytes(b), bytes(c));
    from_bytes(std::array::from_fn(|i| {
        let k = (c[i] & 31) as usize;
        if k < 16 { a[k] } else { b[k - 16] }
    }))
}

fn merge(a: u128, b: u128, size: usize, high: bool) -> u128 {
    let (a, b) = (bytes(a), bytes(b));
    let base = if high { 0 } else { 8 };
    let mut out = [0u8; 16];
    for e in 0..8 / size {
        for k in 0..size {
            out[2 * e * size + k] = a[base + e * size + k];
            out[2 * e * size + size + k] = b[base + e * size + k];
        }
    }
    from_bytes(out)
}

fn splat(v: u128, size: usize, idx: usize) -> u128 {
    let b = bytes(v);
    let start = (idx * size) & 15;
    from_bytes(std::array::from_fn(|i| b[start + i % size]))
}

fn rot_words(v: u128, z: u32) -> u128 {
    v.rotate_left(32 * (z & 3))
}

impl Thread {
    fn vmx_check(&self) -> R<()> {
        if self.msr & msr::VMX == 0 { Err(Exc::Interrupt { vector: vector::VMX_UNAVAILABLE, srr1: 0, hv: false }) } else { Ok(()) }
    }

    fn vsat(&mut self, flag: bool) {
        if flag {
            self.vscr |= SAT;
        }
    }

    /// Flush a denormal to a signed zero in non-Java mode.
    fn fz(&self, w: u32) -> u32 {
        if self.vscr & NJ != 0 && w & 0x7F80_0000 == 0 { w & 0x8000_0000 } else { w }
    }

    /// Element-wise float operation with VMX NaN rules: the first NaN
    /// input propagates (quieted); a NaN produced here is the default.
    #[inline]
    fn fmap<const N: usize>(&self, ins: [u128; N], f: impl Fn([f32; N]) -> f32) -> u128 {
        let ws = ins.map(words);
        from_words(std::array::from_fn(|e| {
            let args: [u32; N] = std::array::from_fn(|k| self.fz(ws[k][e]));
            if let Some(n) = args.iter().find(|&&w| is_nan32(w)) {
                return n | 0x40_0000;
            }
            let r = f(args.map(f32::from_bits)).to_bits();
            if is_nan32(r) { QNAN32 } else { self.fz(r) }
        }))
    }

    /// Float compare producing an all-ones/all-zeros mask per element.
    fn fcmp(&self, a: u128, b: u128, f: impl Fn(f32, f32) -> bool) -> u128 {
        let (a, b) = (words(a), words(b));
        from_words(std::array::from_fn(|i| {
            let (x, y) = (f32::from_bits(self.fz(a[i])), f32::from_bits(self.fz(b[i])));
            mask_w(f(x, y))
        }))
    }

    /// CR6 for a recorded compare: all true -> 8, none true -> 2.
    fn cmp_cr6(&mut self, r: u128) {
        let v = if r == u128::MAX {
            8
        } else if r == 0 {
            2
        } else {
            0
        };
        self.set_cr_field(6, v);
    }

    /// vcmpbfp: bit 31 set when a > b, bit 30 when a < -b.
    fn cmp_bounds(&mut self, a: u128, b: u128, rc: bool) -> u128 {
        let (a, b) = (words(a), words(b));
        let r = from_words(std::array::from_fn(|i| {
            let (x, y) = (f32::from_bits(self.fz(a[i])), f32::from_bits(self.fz(b[i])));
            if x.is_nan() || y.is_nan() { 0xC000_0000 } else { ((!(x <= y)) as u32) << 31 | ((!(x >= -y)) as u32) << 30 }
        }));
        if rc {
            self.set_cr_field(6, if r == 0 { 2 } else { 0 });
        }
        r
    }

    /// Float to integer word with saturation, scaled by 2^uimm.
    fn ctxs(&mut self, b: u128, uimm: u32, signed: bool) -> u128 {
        let mut s = false;
        let scale = (2.0f64).powi(uimm as i32);
        let w = words(b).map(|w| {
            let w = self.fz(w);
            if is_nan32(w) {
                return 0;
            }
            let x = (f32::from_bits(w) as f64 * scale).trunc();
            if signed {
                sat(
                    if x.is_finite() {
                        x.clamp(-1e19, 1e19) as i64
                    } else if x > 0.0 {
                        i64::MAX
                    } else {
                        i64::MIN
                    },
                    i32::MIN as i64,
                    i32::MAX as i64,
                    &mut s,
                ) as i32 as u32
            } else {
                sat(
                    if x.is_finite() {
                        x.clamp(-1e19, 1e19) as i64
                    } else if x > 0.0 {
                        i64::MAX
                    } else {
                        i64::MIN
                    },
                    0,
                    u32::MAX as i64,
                    &mut s,
                ) as u32
            }
        });
        self.vsat(s);
        from_words(w)
    }

    fn cfx(&self, b: u128, uimm: u32, signed: bool) -> u128 {
        let scale = (2.0f64).powi(-(uimm as i32));
        from_words(words(b).map(|w| {
            let x = if signed { w as i32 as f64 } else { w as f64 };
            ((x * scale) as f32).to_bits()
        }))
    }

    /// Pack two vectors of `from`-byte elements into one of half the size.
    fn pack(&mut self, a: u128, b: u128, from: usize, src_signed: bool, dst_signed: bool, saturate: bool) -> u128 {
        let mut s = false;
        let src: Vec<i64> = if from == 2 {
            halves(a).iter().chain(halves(b).iter()).map(|&h| if src_signed { h as i16 as i64 } else { h as i64 }).collect()
        } else {
            words(a).iter().chain(words(b).iter()).map(|&w| if src_signed { w as i32 as i64 } else { w as i64 }).collect()
        };
        let bits = 8 * from as u32 / 2;
        let (lo, hi) = if dst_signed { (-(1i64 << (bits - 1)), (1i64 << (bits - 1)) - 1) } else { (0, (1i64 << bits) - 1) };
        let out: Vec<u64> =
            src.iter().map(|&v| if saturate { sat(v, lo, hi, &mut s) as u64 } else { v as u64 } & ((1u64 << bits) - 1)).collect();
        self.vsat(s);
        if from == 2 { from_bytes(std::array::from_fn(|i| out[i] as u8)) } else { from_halves(std::array::from_fn(|i| out[i] as u16)) }
    }

    fn unpack_signed(&self, v: u128, from: usize, high: bool) -> u128 {
        if from == 1 {
            let b = bytes(v);
            let base = if high { 0 } else { 8 };
            from_halves(std::array::from_fn(|i| b[base + i] as i8 as i16 as u16))
        } else {
            let h = halves(v);
            let base = if high { 0 } else { 4 };
            from_words(std::array::from_fn(|i| h[base + i] as i16 as i32 as u32))
        }
    }

    // ---- loads and stores -------------------------------------------

    fn vload(&mut self, bus: &mut dyn Bus, ea: u64) -> R<u128> {
        let mut b = [0u8; 16];
        self.read_n(bus, ea & !15, &mut b)?;
        Ok(from_bytes(b))
    }

    /// The vector loads and stores; `kind` names the operation.
    fn vmem(&mut self, bus: &mut dyn Bus, kind: VMem, vd: usize, ea: u64) -> R<()> {
        let sh = (ea & 15) as usize;
        match kind {
            VMem::Lvsl => self.vr[vd] = from_bytes(std::array::from_fn(|i| (sh + i) as u8)),
            VMem::Lvsr => self.vr[vd] = from_bytes(std::array::from_fn(|i| (16 - sh + i) as u8)),
            VMem::Lvx => self.vr[vd] = self.vload(bus, ea)?,
            VMem::Lve(size) => {
                let at = sh & !(size - 1);
                let mut b = bytes(self.vr[vd]);
                self.read_n(bus, ea & !(size as u64 - 1), &mut b[at..at + size])?;
                self.vr[vd] = from_bytes(b);
            }
            VMem::Stx => {
                let b = bytes(self.vr[vd]);
                self.write_n(bus, ea & !15, &b)?;
            }
            VMem::Ste(size) => {
                let at = sh & !(size - 1);
                let b = bytes(self.vr[vd]);
                self.write_n(bus, ea & !(size as u64 - 1), &b[at..at + size])?;
            }
            VMem::Lvlx => {
                let q = bytes(self.vload(bus, ea)?);
                self.vr[vd] = from_bytes(std::array::from_fn(|i| if i + sh < 16 { q[i + sh] } else { 0 }));
            }
            VMem::Lvrx => {
                if sh == 0 {
                    self.vr[vd] = 0;
                } else {
                    let q = bytes(self.vload(bus, ea)?);
                    self.vr[vd] = from_bytes(std::array::from_fn(|i| if i >= 16 - sh { q[i - (16 - sh)] } else { 0 }));
                }
            }
            VMem::Stvlx => {
                let b = bytes(self.vr[vd]);
                self.write_n(bus, ea, &b[..16 - sh])?;
            }
            VMem::Stvrx => {
                if sh != 0 {
                    let b = bytes(self.vr[vd]);
                    self.write_n(bus, ea & !15, &b[16 - sh..])?;
                }
            }
        }
        Ok(())
    }

    /// Opcode-31 vector loads/stores. Returns false if `x` is not one.
    pub(super) fn op31_vmx(&mut self, bus: &mut dyn Bus, x: u32, vd: usize, ea: u64) -> R<bool> {
        let kind = match x {
            6 => VMem::Lvsl,
            38 => VMem::Lvsr,
            7 => VMem::Lve(1),
            39 => VMem::Lve(2),
            71 => VMem::Lve(4),
            103 | 359 => VMem::Lvx,
            135 => VMem::Ste(1),
            167 => VMem::Ste(2),
            199 => VMem::Ste(4),
            231 | 487 => VMem::Stx,
            519 | 775 => VMem::Lvlx,
            551 | 807 => VMem::Lvrx,
            647 | 903 => VMem::Stvlx,
            679 | 935 => VMem::Stvrx,
            // dst, dstst, dss: stream hints
            342 | 374 | 822 => return Ok(true),
            _ => return Ok(false),
        };
        self.vmx_check()?;
        self.vmem(bus, kind, vd, ea)?;
        Ok(true)
    }

    // ---- opcode 4 -------------------------------------------------------

    pub(super) fn op4(&mut self, bus: &mut dyn Bus, i: Insn) -> R<()> {
        self.vmx_check()?;
        let w = i.0;
        if w & 0x10 != 0 {
            // vsldoi128
            let sh = ((w >> 6) & 15) as usize;
            let (d, a, b) = (vd128(w), va128(w), vb128(w));
            self.vr[d] = shift_concat(self.vr[a], self.vr[b], sh);
            return Ok(());
        }
        if w & 0x30 == 0 && w & 3 == 3 {
            // VMX128 loads/stores
            let kind = match w & 0x7F3 {
                0x003 => VMem::Lvsl,
                0x043 => VMem::Lvsr,
                0x083 => VMem::Lve(4),
                0x0C3 | 0x2C3 => VMem::Lvx,
                0x183 => VMem::Ste(4),
                0x1C3 | 0x3C3 => VMem::Stx,
                0x403 | 0x603 => VMem::Lvlx,
                0x443 | 0x643 => VMem::Lvrx,
                0x503 | 0x703 => VMem::Stvlx,
                0x543 | 0x743 => VMem::Stvrx,
                _ => return Err(program(srr1::ILLEGAL)),
            };
            let ea = self.ra0(i).wrapping_add(self.gpr[i.rb()]);
            return self.vmem(bus, kind, vd128(w), ea);
        }
        let (d, a, b, c) = (i.rt(), i.ra(), i.rb(), i.rc_reg());
        let (va, vb, vc) = (self.vr[a], self.vr[b], self.vr[c]);
        if w & 0x30 == 0x20 {
            self.vr[d] = self.va_form(w, va, vb, vc)?;
            return Ok(());
        }
        if w & 0x3F == 6 {
            let rc = w & 0x400 != 0;
            let r = match w & 0x3FF {
                6 => map_b(va, vb, |x, y| mask_b(x == y)),
                70 => map_h(va, vb, |x, y| mask_h(x == y)),
                134 => map_w(va, vb, |x, y| mask_w(x == y)),
                198 => self.fcmp(va, vb, |x, y| x == y),
                454 => self.fcmp(va, vb, |x, y| x >= y),
                518 => map_b(va, vb, |x, y| mask_b(x > y)),
                582 => map_h(va, vb, |x, y| mask_h(x > y)),
                646 => map_w(va, vb, |x, y| mask_w(x > y)),
                710 => self.fcmp(va, vb, |x, y| x > y),
                774 => map_b(va, vb, |x, y| mask_b((x as i8) > (y as i8))),
                838 => map_h(va, vb, |x, y| mask_h((x as i16) > (y as i16))),
                902 => map_w(va, vb, |x, y| mask_w((x as i32) > (y as i32))),
                966 => {
                    self.vr[d] = self.cmp_bounds(va, vb, rc);
                    return Ok(());
                }
                _ => return Err(program(srr1::ILLEGAL)),
            };
            if rc {
                self.cmp_cr6(r);
            }
            self.vr[d] = r;
            return Ok(());
        }
        if w & 0x7FF == 1604 {
            // mtvscr
            self.vscr = vb as u32;
            return Ok(());
        }
        self.vr[d] = self.vx_form(w & 0x7FF, a, va, vb)?;
        Ok(())
    }

    fn va_form(&mut self, w: u32, a: u128, b: u128, c: u128) -> R<u128> {
        let xo = w & 0x3F;
        let mut s = false;
        let r = match xo {
            32 | 33 => {
                // vmhaddshs, vmhraddshs
                let round = if xo == 33 { 0x4000 } else { 0 };
                let (a, b, c) = (halves(a), halves(b), halves(c));
                from_halves(std::array::from_fn(|i| {
                    let p = ((a[i] as i16 as i64) * (b[i] as i16 as i64) + round) >> 15;
                    sat(p + c[i] as i16 as i64, -32768, 32767, &mut s) as u16
                }))
            }
            34 => {
                // vmladduhm
                let (a, b, c) = (halves(a), halves(b), halves(c));
                from_halves(std::array::from_fn(|i| a[i].wrapping_mul(b[i]).wrapping_add(c[i])))
            }
            36 | 37 => {
                // vmsumubm, vmsummbm
                let (a, b, c) = (bytes(a), bytes(b), words(c));
                from_words(std::array::from_fn(|i| {
                    let mut sum = c[i] as i64;
                    for k in 0..4 {
                        let x = if xo == 37 { a[4 * i + k] as i8 as i64 } else { a[4 * i + k] as i64 };
                        sum += x * b[4 * i + k] as i64;
                    }
                    sum as u32
                }))
            }
            38..=41 => {
                // vmsumuhm, vmsumuhs, vmsumshm, vmsumshs
                let signed = xo >= 40;
                let saturate = xo & 1 != 0;
                let (a, b, c) = (halves(a), halves(b), words(c));
                from_words(std::array::from_fn(|i| {
                    let ext = |h: u16| if signed { h as i16 as i64 } else { h as i64 };
                    let cv = if signed { c[i] as i32 as i64 } else { c[i] as i64 };
                    let sum = cv + ext(a[2 * i]) * ext(b[2 * i]) + ext(a[2 * i + 1]) * ext(b[2 * i + 1]);
                    if !saturate {
                        sum as u32
                    } else if signed {
                        sat(sum, i32::MIN as i64, i32::MAX as i64, &mut s) as u32
                    } else {
                        sat(sum, 0, u32::MAX as i64, &mut s) as u32
                    }
                }))
            }
            42 => (a & !c) | (b & c),                                     // vsel
            43 => perm(a, b, c),                                          // vperm
            44 => shift_concat(a, b, ((w >> 6) & 15) as usize),           // vsldoi
            46 => self.fmap([a, b, c], |f| f[0].mul_add(f[2], f[1])),     // vmaddfp
            47 => self.fmap([a, b, c], |f| -(f[0].mul_add(f[2], -f[1]))), // vnmsubfp
            _ => return Err(program(srr1::ILLEGAL)),
        };
        self.vsat(s);
        Ok(r)
    }

    fn vx_form(&mut self, xo: u32, ra: usize, a: u128, b: u128) -> R<u128> {
        let mut s = false;
        let uimm = ra as u32;
        let simm = ((ra as i32) << 27) >> 27;
        let r = match xo {
            // modulo add/sub
            0 => map_b(a, b, u8::wrapping_add),
            64 => map_h(a, b, u16::wrapping_add),
            128 => map_w(a, b, u32::wrapping_add),
            1024 => map_b(a, b, u8::wrapping_sub),
            1088 => map_h(a, b, u16::wrapping_sub),
            1152 => map_w(a, b, u32::wrapping_sub),
            384 => map_w(a, b, |x, y| x.overflowing_add(y).1 as u32), // vaddcuw
            1408 => map_w(a, b, |x, y| (x >= y) as u32),              // vsubcuw
            // saturating add/sub
            512 => map_b(a, b, |x, y| sat(x as i64 + y as i64, 0, 255, &mut s) as u8),
            576 => map_h(a, b, |x, y| sat(x as i64 + y as i64, 0, 65535, &mut s) as u16),
            640 => map_w(a, b, |x, y| sat(x as i64 + y as i64, 0, u32::MAX as i64, &mut s) as u32),
            768 => map_b(a, b, |x, y| sat(x as i8 as i64 + y as i8 as i64, -128, 127, &mut s) as u8),
            832 => map_h(a, b, |x, y| sat(x as i16 as i64 + y as i16 as i64, -32768, 32767, &mut s) as u16),
            896 => map_w(a, b, |x, y| sat(x as i32 as i64 + y as i32 as i64, i32::MIN as i64, i32::MAX as i64, &mut s) as u32),
            1536 => map_b(a, b, |x, y| sat(x as i64 - y as i64, 0, 255, &mut s) as u8),
            1600 => map_h(a, b, |x, y| sat(x as i64 - y as i64, 0, 65535, &mut s) as u16),
            1664 => map_w(a, b, |x, y| sat(x as i64 - y as i64, 0, u32::MAX as i64, &mut s) as u32),
            1792 => map_b(a, b, |x, y| sat(x as i8 as i64 - y as i8 as i64, -128, 127, &mut s) as u8),
            1856 => map_h(a, b, |x, y| sat(x as i16 as i64 - y as i16 as i64, -32768, 32767, &mut s) as u16),
            1920 => map_w(a, b, |x, y| sat(x as i32 as i64 - y as i32 as i64, i32::MIN as i64, i32::MAX as i64, &mut s) as u32),
            // max / min
            2 => map_b(a, b, |x, y| x.max(y)),
            66 => map_h(a, b, |x, y| x.max(y)),
            130 => map_w(a, b, |x, y| x.max(y)),
            258 => map_b(a, b, |x, y| (x as i8).max(y as i8) as u8),
            322 => map_h(a, b, |x, y| (x as i16).max(y as i16) as u16),
            386 => map_w(a, b, |x, y| (x as i32).max(y as i32) as u32),
            514 => map_b(a, b, |x, y| x.min(y)),
            578 => map_h(a, b, |x, y| x.min(y)),
            642 => map_w(a, b, |x, y| x.min(y)),
            770 => map_b(a, b, |x, y| (x as i8).min(y as i8) as u8),
            834 => map_h(a, b, |x, y| (x as i16).min(y as i16) as u16),
            898 => map_w(a, b, |x, y| (x as i32).min(y as i32) as u32),
            // averages
            1026 => map_b(a, b, |x, y| ((x as u32 + y as u32 + 1) >> 1) as u8),
            1090 => map_h(a, b, |x, y| ((x as u32 + y as u32 + 1) >> 1) as u16),
            1154 => map_w(a, b, |x, y| ((x as u64 + y as u64 + 1) >> 1) as u32),
            1282 => map_b(a, b, |x, y| ((x as i8 as i32 + y as i8 as i32 + 1) >> 1) as u8),
            1346 => map_h(a, b, |x, y| ((x as i16 as i32 + y as i16 as i32 + 1) >> 1) as u16),
            1410 => map_w(a, b, |x, y| ((x as i32 as i64 + y as i32 as i64 + 1) >> 1) as u32),
            // rotates and shifts
            4 => map_b(a, b, |x, y| x.rotate_left(y as u32 & 7)),
            68 => map_h(a, b, |x, y| x.rotate_left(y as u32 & 15)),
            132 => map_w(a, b, |x, y| x.rotate_left(y & 31)),
            260 => map_b(a, b, |x, y| x << (y & 7)),
            324 => map_h(a, b, |x, y| x << (y & 15)),
            388 => map_w(a, b, |x, y| x << (y & 31)),
            516 => map_b(a, b, |x, y| x >> (y & 7)),
            580 => map_h(a, b, |x, y| x >> (y & 15)),
            644 => map_w(a, b, |x, y| x >> (y & 31)),
            772 => map_b(a, b, |x, y| ((x as i8) >> (y & 7)) as u8),
            836 => map_h(a, b, |x, y| ((x as i16) >> (y & 15)) as u16),
            900 => map_w(a, b, |x, y| ((x as i32) >> (y & 31)) as u32),
            452 => a << (b as u32 & 7),                          // vsl
            708 => a >> (b as u32 & 7),                          // vsr
            1036 => shift_left_octets(a, (b as u32 >> 3) & 15),  // vslo
            1100 => shift_right_octets(a, (b as u32 >> 3) & 15), // vsro
            // logic
            1028 => a & b,
            1092 => a & !b,
            1156 => a | b,
            1220 => a ^ b,
            1284 => !(a | b),
            // merges
            12 => merge(a, b, 1, true),
            76 => merge(a, b, 2, true),
            140 => merge(a, b, 4, true),
            268 => merge(a, b, 1, false),
            332 => merge(a, b, 2, false),
            396 => merge(a, b, 4, false),
            // splats
            524 => splat(b, 1, uimm as usize & 15),
            588 => splat(b, 2, uimm as usize & 7),
            652 => splat(b, 4, uimm as usize & 3),
            780 => from_bytes([simm as u8; 16]),
            844 => from_halves([simm as u16; 8]),
            908 => from_words([simm as u32; 4]),
            // packs
            14 => self.pack(a, b, 2, false, false, false),
            78 => self.pack(a, b, 4, false, false, false),
            142 => self.pack(a, b, 2, false, false, true),
            206 => self.pack(a, b, 4, false, false, true),
            270 => self.pack(a, b, 2, true, false, true),
            334 => self.pack(a, b, 4, true, false, true),
            398 => self.pack(a, b, 2, true, true, true),
            462 => self.pack(a, b, 4, true, true, true),
            782 => {
                // vpkpx
                let ws: Vec<u32> = words(a).iter().chain(words(b).iter()).copied().collect();
                from_halves(std::array::from_fn(|i| {
                    let w = ws[i];
                    (((w >> 24) & 1) << 15 | ((w >> 19) & 31) << 10 | ((w >> 11) & 31) << 5 | ((w >> 3) & 31)) as u16
                }))
            }
            // unpacks
            526 => self.unpack_signed(b, 1, true),
            654 => self.unpack_signed(b, 1, false),
            590 => self.unpack_signed(b, 2, true),
            718 => self.unpack_signed(b, 2, false),
            846 | 974 => {
                // vupkhpx, vupklpx
                let h = halves(b);
                let base = if xo == 846 { 0 } else { 4 };
                from_words(std::array::from_fn(|i| {
                    let p = h[base + i] as u32;
                    let a = if p & 0x8000 != 0 { 0xFF } else { 0 };
                    a << 24 | ((p >> 10) & 31) << 16 | ((p >> 5) & 31) << 8 | (p & 31)
                }))
            }
            // multiplies (even = elements 0, 2, ...; odd = 1, 3, ...)
            8 | 264 | 520 | 776 => {
                let odd = xo == 8 || xo == 264;
                let signed = xo == 264 || xo == 776;
                let (a, b) = (bytes(a), bytes(b));
                from_halves(std::array::from_fn(|i| {
                    let k = 2 * i + odd as usize;
                    if signed { ((a[k] as i8 as i16) * (b[k] as i8 as i16)) as u16 } else { a[k] as u16 * b[k] as u16 }
                }))
            }
            72 | 328 | 584 | 840 => {
                let odd = xo == 72 || xo == 328;
                let signed = xo == 328 || xo == 840;
                let (a, b) = (halves(a), halves(b));
                from_words(std::array::from_fn(|i| {
                    let k = 2 * i + odd as usize;
                    if signed { ((a[k] as i16 as i32) * (b[k] as i16 as i32)) as u32 } else { a[k] as u32 * b[k] as u32 }
                }))
            }
            // sums across
            1544 | 1800 => {
                let signed = xo == 1800;
                let (a, b) = (bytes(a), words(b));
                from_words(std::array::from_fn(|i| {
                    let mut sum = if signed { b[i] as i32 as i64 } else { b[i] as i64 };
                    for k in 0..4 {
                        sum += if signed { a[4 * i + k] as i8 as i64 } else { a[4 * i + k] as i64 };
                    }
                    if signed {
                        sat(sum, i32::MIN as i64, i32::MAX as i64, &mut s) as u32
                    } else {
                        sat(sum, 0, u32::MAX as i64, &mut s) as u32
                    }
                }))
            }
            1608 => {
                let (a, b) = (halves(a), words(b));
                from_words(std::array::from_fn(|i| {
                    let sum = b[i] as i32 as i64 + a[2 * i] as i16 as i64 + a[2 * i + 1] as i16 as i64;
                    sat(sum, i32::MIN as i64, i32::MAX as i64, &mut s) as u32
                }))
            }
            1672 => {
                let (a, b) = (words(a), words(b));
                let x = |k: usize| a[k] as i32 as i64;
                let lo = sat(x(0) + x(1) + b[1] as i32 as i64, i32::MIN as i64, i32::MAX as i64, &mut s) as u32;
                let hi = sat(x(2) + x(3) + b[3] as i32 as i64, i32::MIN as i64, i32::MAX as i64, &mut s) as u32;
                from_words([0, lo, 0, hi])
            }
            1928 => {
                let (a, b) = (words(a), words(b));
                let sum = a.iter().map(|&w| w as i32 as i64).sum::<i64>() + b[3] as i32 as i64;
                from_words([0, 0, 0, sat(sum, i32::MIN as i64, i32::MAX as i64, &mut s) as u32])
            }
            // float
            10 => self.fmap([a, b], |f| f[0] + f[1]),
            74 => self.fmap([a, b], |f| f[0] - f[1]),
            1034 => self.fmap([a, b], fmax),
            1098 => self.fmap([a, b], fmin),
            266 => self.fmap([b], |f| 1.0 / f[0]),
            330 => self.fmap([b], |f| 1.0 / f[0].sqrt()),
            394 => self.fmap([b], |f| f[0].exp2()),
            458 => self.fmap([b], |f| f[0].log2()),
            522 => self.fmap([b], |f| f[0].round_ties_even()),
            586 => self.fmap([b], |f| f[0].trunc()),
            650 => self.fmap([b], |f| f[0].ceil()),
            714 => self.fmap([b], |f| f[0].floor()),
            778 => self.cfx(b, uimm, false),
            842 => self.cfx(b, uimm, true),
            906 => self.ctxs(b, uimm, false),
            970 => self.ctxs(b, uimm, true),
            // VSCR
            1540 => self.vscr as u128,
            _ => return Err(program(srr1::ILLEGAL)),
        };
        self.vsat(s);
        Ok(r)
    }

    // ---- opcode 5: VMX128 arithmetic and logic ---------------------------

    pub(super) fn op5(&mut self, i: Insn) -> R<()> {
        self.vmx_check()?;
        let w = i.0;
        let (d, a, b) = (vd128(w), va128(w), vb128(w));
        let (vd, va, vb) = (self.vr[d], self.vr[a], self.vr[b]);
        if w & 0x210 == 0 {
            // vperm128: control vector in the 3-bit VC field
            let c = ((w >> 6) & 7) as usize;
            self.vr[d] = perm(va, vb, self.vr[c]);
            return Ok(());
        }
        let r = match w & 0x3D0 {
            0x010 => self.fmap([va, vb], |f| f[0] + f[1]),
            0x050 => self.fmap([va, vb], |f| f[0] - f[1]),
            0x090 => self.fmap([va, vb], |f| f[0] * f[1]),
            0x0D0 => self.fmap([va, vb, vd], |f| f[0].mul_add(f[1], f[2])), // vmaddfp128
            0x110 => self.fmap([va, vd, vb], |f| f[0].mul_add(f[1], f[2])), // vmaddcfp128
            0x150 => self.fmap([va, vb, vd], |f| -(f[0].mul_add(f[1], -f[2]))), // vnmsubfp128
            0x190 | 0x1D0 => {
                // vmsum3fp128, vmsum4fp128: dot product splatted
                let n = if w & 0x3D0 == 0x190 { 3 } else { 4 };
                let (x, y) = (words(va), words(vb));
                let mut nan = None;
                let mut sum = 0.0f32;
                for k in 0..n {
                    let (p, q) = (self.fz(x[k]), self.fz(y[k]));
                    if nan.is_none() {
                        if is_nan32(p) {
                            nan = Some(p | 0x40_0000);
                        } else if is_nan32(q) {
                            nan = Some(q | 0x40_0000);
                        }
                    }
                    sum += f32::from_bits(p) * f32::from_bits(q);
                }
                let r = nan.unwrap_or_else(|| if sum.is_nan() { QNAN32 } else { self.fz(sum.to_bits()) });
                from_words([r; 4])
            }
            0x210 => va & vb,
            0x250 => va & !vb,
            0x290 => !(va | vb),
            0x2D0 => va | vb,
            0x310 => va ^ vb,
            0x350 => (va & !vd) | (vb & vd), // vsel128: vD is the selector
            0x390 => shift_left_octets(va, (vb as u32 >> 3) & 15),
            0x3D0 => shift_right_octets(va, (vb as u32 >> 3) & 15),
            0x200 => self.pack(va, vb, 2, true, true, true),    // vpkshss128
            0x240 => self.pack(va, vb, 2, true, false, true),   // vpkshus128
            0x280 => self.pack(va, vb, 4, true, true, true),    // vpkswss128
            0x2C0 => self.pack(va, vb, 4, true, false, true),   // vpkswus128
            0x300 => self.pack(va, vb, 2, false, false, false), // vpkuhum128
            0x340 => self.pack(va, vb, 2, false, false, true),  // vpkuhus128
            0x380 => self.pack(va, vb, 4, false, false, false), // vpkuwum128
            0x3C0 => self.pack(va, vb, 4, false, false, true),  // vpkuwus128
            _ => return Err(program(srr1::ILLEGAL)),
        };
        self.vr[d] = r;
        Ok(())
    }

    fn no_format(&self, insn: u32, what: &str) -> Exc {
        Exc::Halt(crate::Halt::Unimplemented { pc: self.pc, insn, what: format!("{what} format") })
    }

    // ---- opcode 6: VMX128 compares, conversions, permutes -----------------

    pub(super) fn op6(&mut self, i: Insn) -> R<()> {
        self.vmx_check()?;
        let w = i.0;
        let (d, a, b) = (vd128(w), va128(w), vb128(w));
        let (vd, va, vb) = (self.vr[d], self.vr[a], self.vr[b]);
        let imm = (w >> 16) & 31;
        // With 0x200 clear, bit 0x20 belongs to vA instead.
        let r = if w & 0x230 == 0x230 {
            match w & 0x7F0 {
                0x230 => self.ctxs(vb, imm, true),  // vcfpsxws128
                0x270 => self.ctxs(vb, imm, false), // vcfpuxws128
                0x2B0 => self.cfx(vb, imm, true),   // vcsxwfp128
                0x2F0 => self.cfx(vb, imm, false),  // vcuxwfp128
                0x330 => self.fmap([vb], |f| f[0].floor()),
                0x370 => self.fmap([vb], |f| f[0].round_ties_even()),
                0x3B0 => self.fmap([vb], |f| f[0].ceil()),
                0x3F0 => self.fmap([vb], |f| f[0].trunc()),
                0x630 => self.fmap([vb], |f| 1.0 / f[0]),
                0x670 => self.fmap([vb], |f| 1.0 / f[0].sqrt()),
                0x6B0 => self.fmap([vb], |f| f[0].exp2()),
                0x6F0 => self.fmap([vb], |f| f[0].log2()),
                0x730 => splat(vb, 4, imm as usize & 3),                       // vspltw128
                0x770 => from_words([(((imm as i32) << 27) >> 27) as u32; 4]), // vspltisw128
                0x7F0 => d3d::unpack(imm >> 2, vb).ok_or_else(|| self.no_format(w, "vupkd3d128"))?,
                _ => return Err(program(srr1::ILLEGAL)),
            }
        } else if w & 0x10 != 0 {
            if w & 0x200 == 0 {
                match w & 0x3D0 {
                    0x050 => map_w(va, vb, |x, y| x.rotate_left(y & 31)),
                    0x0D0 => map_w(va, vb, |x, y| x << (y & 31)),
                    0x150 => map_w(va, vb, |x, y| ((x as i32) >> (y & 31)) as u32),
                    0x1D0 => map_w(va, vb, |x, y| x >> (y & 31)),
                    _ => return Err(program(srr1::ILLEGAL)),
                }
            } else if w & 0x630 == 0x210 {
                // vpermwi128
                let p = imm | ((w >> 6) & 7) << 5;
                let src = words(vb);
                from_words(std::array::from_fn(|k| src[((p >> (6 - 2 * k)) & 3) as usize]))
            } else if w & 0x730 == 0x710 {
                // vrlimi128: rotate vB left by z words, insert the words
                // selected by the mask (0x8 = word 0) into vD.
                let z = (w >> 6) & 3;
                let rot = words(rot_words(vb, z));
                let old = words(vd);
                from_words(std::array::from_fn(|k| if imm & (8 >> k) != 0 { rot[k] } else { old[k] }))
            } else if w & 0x730 == 0x610 {
                d3d::pack(imm >> 2, imm & 3, (w >> 6 & 3) as usize, vd, vb).ok_or_else(|| self.no_format(w, "vpkd3d128"))?
            } else {
                return Err(program(srr1::ILLEGAL));
            }
        } else {
            let rc = w & 0x40 != 0;
            match w & 0x3C0 {
                0x000 | 0x040 | 0x080 | 0x0C0 | 0x100 | 0x140 | 0x200 | 0x240 => {
                    let r = match w & 0x380 {
                        0x000 => self.fcmp(va, vb, |x, y| x == y),
                        0x080 => self.fcmp(va, vb, |x, y| x >= y),
                        0x100 => self.fcmp(va, vb, |x, y| x > y),
                        _ => map_w(va, vb, |x, y| mask_w(x == y)),
                    };
                    if rc {
                        self.cmp_cr6(r);
                    }
                    r
                }
                0x180 | 0x1C0 => self.cmp_bounds(va, vb, rc),
                0x280 => self.fmap([va, vb], fmax),
                0x2C0 => self.fmap([va, vb], fmin),
                0x300 => merge(va, vb, 4, true),
                0x340 => merge(va, vb, 4, false),
                // vupkhsb128, vupkhsh128; vupklsb128, vupklsh128
                0x380 => self.unpack_signed(vb, if w & 0x420 == 0x420 { 2 } else { 1 }, true),
                0x3C0 => self.unpack_signed(vb, if w & 0x420 == 0x420 { 2 } else { 1 }, false),
                _ => return Err(program(srr1::ILLEGAL)),
            }
        };
        self.vr[d] = r;
        Ok(())
    }
}

fn shift_left_octets(v: u128, n: u32) -> u128 {
    if n >= 16 { 0 } else { v << (8 * n) }
}
fn shift_right_octets(v: u128, n: u32) -> u128 {
    if n >= 16 { 0 } else { v >> (8 * n) }
}

/// VMX128 register fields: 5 low bits in the classic position plus high
/// bits scattered into the low end of the instruction word.
fn vd128(w: u32) -> usize {
    (((w >> 21) & 31) | ((w >> 2) & 3) << 5) as usize
}
fn va128(w: u32) -> usize {
    (((w >> 16) & 31) | ((w >> 5) & 1) << 5 | ((w >> 10) & 1) << 6) as usize
}
fn vb128(w: u32) -> usize {
    (((w >> 11) & 31) | (w & 3) << 5) as usize
}

#[derive(Clone, Copy)]
enum VMem {
    Lvsl,
    Lvsr,
    Lvx,
    Lve(usize),
    Stx,
    Ste(usize),
    Lvlx,
    Lvrx,
    Stvlx,
    Stvrx,
}
