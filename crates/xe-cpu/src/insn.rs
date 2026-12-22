//! Instruction field extraction. PowerPC numbers bits from the MSB (bit 0)
//! down to the LSB (bit 31); the helpers here hide that.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Insn(pub u32);

impl Insn {
    #[inline] pub fn opcd(self) -> u32 { self.0 >> 26 }
    /// RT / RS / TO / BO / FRT (bits 6-10).
    #[inline] pub fn rt(self) -> usize { ((self.0 >> 21) & 31) as usize }
    /// RA / BI (bits 11-15).
    #[inline] pub fn ra(self) -> usize { ((self.0 >> 16) & 31) as usize }
    /// RB / SH (bits 16-20).
    #[inline] pub fn rb(self) -> usize { ((self.0 >> 11) & 31) as usize }
    /// RC field for A-form (bits 21-25).
    #[inline] pub fn rc_reg(self) -> usize { ((self.0 >> 6) & 31) as usize }
    #[inline] pub fn rc(self) -> bool { self.0 & 1 != 0 }
    #[inline] pub fn oe(self) -> bool { (self.0 >> 10) & 1 != 0 }
    /// 10-bit extended opcode (X / XL / XFX forms).
    #[inline] pub fn xo10(self) -> u32 { (self.0 >> 1) & 0x3FF }
    #[inline] pub fn simm(self) -> i64 { self.0 as u16 as i16 as i64 }
    #[inline] pub fn uimm(self) -> u64 { (self.0 & 0xFFFF) as u64 }
    /// DS field (bits 16-29) as a byte displacement.
    #[inline] pub fn ds(self) -> i64 { (self.0 & 0xFFFC) as u16 as i16 as i64 }
    /// I-form LI field as a byte displacement.
    #[inline] pub fn li(self) -> i64 { (((self.0 & 0x03FF_FFFC) << 6) as i32 >> 6) as i64 }
    /// B-form BD field as a byte displacement.
    #[inline] pub fn bd(self) -> i64 { (self.0 & 0xFFFC) as u16 as i16 as i64 }
    #[inline] pub fn aa(self) -> bool { (self.0 >> 1) & 1 != 0 }
    #[inline] pub fn lk(self) -> bool { self.0 & 1 != 0 }
    #[inline] pub fn bo(self) -> u32 { (self.0 >> 21) & 31 }
    #[inline] pub fn bi(self) -> u32 { (self.0 >> 16) & 31 }
    #[inline] pub fn crfd(self) -> u32 { (self.0 >> 23) & 7 }
    #[inline] pub fn crfs(self) -> u32 { (self.0 >> 18) & 7 }
    /// L bit of compare instructions (64-bit compare when set).
    #[inline] pub fn cmp_l(self) -> bool { (self.0 >> 21) & 1 != 0 }
    /// M-form SH / MB / ME.
    #[inline] pub fn sh5(self) -> u32 { (self.0 >> 11) & 31 }
    #[inline] pub fn mb5(self) -> u32 { (self.0 >> 6) & 31 }
    #[inline] pub fn me5(self) -> u32 { (self.0 >> 1) & 31 }
    /// MD/MDS/XS-form 6-bit shift: sh[0:4] in bits 16-20, sh[5] in bit 30.
    #[inline] pub fn sh6(self) -> u32 { ((self.0 >> 11) & 31) | (((self.0 >> 1) & 1) << 5) }
    /// MD/MDS-form 6-bit mask begin/end: stored rotated, mb[5] lands in bit 26.
    #[inline] pub fn mb6(self) -> u32 { ((self.0 >> 6) & 31) | (((self.0 >> 5) & 1) << 5) }
    /// SPR / TBR number (the two 5-bit halves are swapped in the encoding).
    #[inline] pub fn spr(self) -> u32 { ((self.0 >> 16) & 31) | (((self.0 >> 11) & 31) << 5) }
    /// FXM field of mtcrf.
    #[inline] pub fn fxm(self) -> u32 { (self.0 >> 12) & 0xFF }
}

/// Mask of ones from bit `mb` to bit `me` inclusive, MSB-first numbering,
/// wrapping when `mb > me`.
#[inline]
pub fn mask64(mb: u32, me: u32) -> u64 {
    let a = u64::MAX >> mb;
    let b = u64::MAX << (63 - me);
    if mb <= me { a & b } else { a | b }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks() {
        assert_eq!(mask64(0, 63), u64::MAX);
        assert_eq!(mask64(63, 63), 1);
        assert_eq!(mask64(0, 0), 1 << 63);
        assert_eq!(mask64(32, 63), 0xFFFF_FFFF);
        assert_eq!(mask64(63, 0), (1 << 63) | 1);
    }

    #[test]
    fn displacements() {
        assert_eq!(Insn(0x4BFF_FFFC).li(), -4);
        assert_eq!(Insn(0x4800_0008).li(), 8);
        assert_eq!(Insn(0x4182_FFF8).bd(), -8);
        assert_eq!(Insn(0x3860_FFFF).simm(), -1);
    }
}
