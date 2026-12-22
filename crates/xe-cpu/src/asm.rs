//! A tiny PowerPC assembler: one function per instruction, returning the
//! encoded word. Used by tests and to build small harness programs.
#![allow(clippy::too_many_arguments)]

pub type Reg = u32;

pub fn d(op: u32, rt: Reg, ra: Reg, imm: u16) -> u32 {
    (op << 26) | (rt << 21) | (ra << 16) | imm as u32
}
pub fn x(op: u32, rt: Reg, ra: Reg, rb: Reg, xo: u32, rc: bool) -> u32 {
    (op << 26) | (rt << 21) | (ra << 16) | (rb << 11) | (xo << 1) | rc as u32
}
pub fn xo(rt: Reg, ra: Reg, rb: Reg, oe: bool, xo: u32, rc: bool) -> u32 {
    (31 << 26) | (rt << 21) | (ra << 16) | (rb << 11) | ((oe as u32) << 10) | (xo << 1) | rc as u32
}
pub fn m(op: u32, rs: Reg, ra: Reg, sh: u32, mb: u32, me: u32, rc: bool) -> u32 {
    (op << 26) | (rs << 21) | (ra << 16) | (sh << 11) | (mb << 6) | (me << 1) | rc as u32
}
pub fn md(rs: Reg, ra: Reg, sh: u32, mb: u32, xo: u32, rc: bool) -> u32 {
    (30 << 26)
        | (rs << 21)
        | (ra << 16)
        | ((sh & 31) << 11)
        | ((mb & 31) << 6)
        | ((mb >> 5) << 5)
        | (xo << 2)
        | ((sh >> 5) << 1)
        | rc as u32
}

pub fn addi(rt: Reg, ra: Reg, si: i16) -> u32 { d(14, rt, ra, si as u16) }
pub fn addis(rt: Reg, ra: Reg, si: i16) -> u32 { d(15, rt, ra, si as u16) }
pub fn li(rt: Reg, si: i16) -> u32 { addi(rt, 0, si) }
pub fn lis(rt: Reg, si: i16) -> u32 { addis(rt, 0, si) }
pub fn addic(rt: Reg, ra: Reg, si: i16) -> u32 { d(12, rt, ra, si as u16) }
pub fn addic_(rt: Reg, ra: Reg, si: i16) -> u32 { d(13, rt, ra, si as u16) }
pub fn subfic(rt: Reg, ra: Reg, si: i16) -> u32 { d(8, rt, ra, si as u16) }
pub fn mulli(rt: Reg, ra: Reg, si: i16) -> u32 { d(7, rt, ra, si as u16) }
pub fn ori(ra: Reg, rs: Reg, ui: u16) -> u32 { d(24, rs, ra, ui) }
pub fn oris(ra: Reg, rs: Reg, ui: u16) -> u32 { d(25, rs, ra, ui) }
pub fn xori(ra: Reg, rs: Reg, ui: u16) -> u32 { d(26, rs, ra, ui) }
pub fn andi_(ra: Reg, rs: Reg, ui: u16) -> u32 { d(28, rs, ra, ui) }
pub fn andis_(ra: Reg, rs: Reg, ui: u16) -> u32 { d(29, rs, ra, ui) }
pub fn nop() -> u32 { ori(0, 0, 0) }

pub fn cmpwi(crf: u32, ra: Reg, si: i16) -> u32 { d(11, crf << 2, ra, si as u16) }
pub fn cmpdi(crf: u32, ra: Reg, si: i16) -> u32 { d(11, (crf << 2) | 1, ra, si as u16) }
pub fn cmplwi(crf: u32, ra: Reg, ui: u16) -> u32 { d(10, crf << 2, ra, ui) }
pub fn cmpldi(crf: u32, ra: Reg, ui: u16) -> u32 { d(10, (crf << 2) | 1, ra, ui) }
pub fn cmpw(crf: u32, ra: Reg, rb: Reg) -> u32 { x(31, crf << 2, ra, rb, 0, false) }
pub fn cmpd(crf: u32, ra: Reg, rb: Reg) -> u32 { x(31, (crf << 2) | 1, ra, rb, 0, false) }
pub fn cmplw(crf: u32, ra: Reg, rb: Reg) -> u32 { x(31, crf << 2, ra, rb, 32, false) }
pub fn cmpld(crf: u32, ra: Reg, rb: Reg) -> u32 { x(31, (crf << 2) | 1, ra, rb, 32, false) }

pub fn add(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 266, false) }
pub fn addo_(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, true, 266, true) }
pub fn addc(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 10, false) }
pub fn adde(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 138, false) }
pub fn addze(rt: Reg, ra: Reg) -> u32 { xo(rt, ra, 0, false, 202, false) }
pub fn addme(rt: Reg, ra: Reg) -> u32 { xo(rt, ra, 0, false, 234, false) }
pub fn subf(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 40, false) }
pub fn subf_(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 40, true) }
pub fn subfc(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 8, false) }
pub fn subfe(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 136, false) }
pub fn subfze(rt: Reg, ra: Reg) -> u32 { xo(rt, ra, 0, false, 200, false) }
pub fn neg(rt: Reg, ra: Reg) -> u32 { xo(rt, ra, 0, false, 104, false) }
pub fn nego(rt: Reg, ra: Reg) -> u32 { xo(rt, ra, 0, true, 104, false) }
pub fn mullw(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 235, false) }
pub fn mullwo(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, true, 235, false) }
pub fn mulld(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 233, false) }
pub fn mulhw(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 75, false) }
pub fn mulhwu(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 11, false) }
pub fn mulhd(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 73, false) }
pub fn mulhdu(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 9, false) }
pub fn divw(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 491, false) }
pub fn divwo(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, true, 491, false) }
pub fn divwu(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 459, false) }
pub fn divd(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 489, false) }
pub fn divdu(rt: Reg, ra: Reg, rb: Reg) -> u32 { xo(rt, ra, rb, false, 457, false) }

pub fn and(ra: Reg, rs: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 28, false) }
pub fn andc(ra: Reg, rs: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 60, false) }
pub fn or(ra: Reg, rs: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 444, false) }
pub fn or_(ra: Reg, rs: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 444, true) }
pub fn mr(ra: Reg, rs: Reg) -> u32 { or(ra, rs, rs) }
pub fn orc(ra: Reg, rs: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 412, false) }
pub fn xor(ra: Reg, rs: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 316, false) }
pub fn nand(ra: Reg, rs: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 476, false) }
pub fn nor(ra: Reg, rs: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 124, false) }
pub fn eqv(ra: Reg, rs: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 284, false) }
pub fn slw(ra: Reg, rs: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 24, false) }
pub fn srw(ra: Reg, rs: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 536, false) }
pub fn sraw(ra: Reg, rs: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 792, false) }
pub fn srawi(ra: Reg, rs: Reg, sh: u32) -> u32 { x(31, rs, ra, sh, 824, false) }
pub fn sld(ra: Reg, rs: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 27, false) }
pub fn srd(ra: Reg, rs: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 539, false) }
pub fn srad(ra: Reg, rs: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 794, false) }
pub fn sradi(ra: Reg, rs: Reg, sh: u32) -> u32 {
    (31 << 26) | (rs << 21) | (ra << 16) | ((sh & 31) << 11) | (413 << 2) | ((sh >> 5) << 1)
}
pub fn cntlzw(ra: Reg, rs: Reg) -> u32 { x(31, rs, ra, 0, 26, false) }
pub fn cntlzd(ra: Reg, rs: Reg) -> u32 { x(31, rs, ra, 0, 58, false) }
pub fn extsb(ra: Reg, rs: Reg) -> u32 { x(31, rs, ra, 0, 954, false) }
pub fn extsh(ra: Reg, rs: Reg) -> u32 { x(31, rs, ra, 0, 922, false) }
pub fn extsw(ra: Reg, rs: Reg) -> u32 { x(31, rs, ra, 0, 986, false) }

pub fn rlwinm(ra: Reg, rs: Reg, sh: u32, mb: u32, me: u32) -> u32 { m(21, rs, ra, sh, mb, me, false) }
pub fn rlwimi(ra: Reg, rs: Reg, sh: u32, mb: u32, me: u32) -> u32 { m(20, rs, ra, sh, mb, me, false) }
pub fn rlwnm(ra: Reg, rs: Reg, rb: Reg, mb: u32, me: u32) -> u32 { m(23, rs, ra, rb, mb, me, false) }
pub fn slwi(ra: Reg, rs: Reg, n: u32) -> u32 { rlwinm(ra, rs, n, 0, 31 - n) }
pub fn srwi(ra: Reg, rs: Reg, n: u32) -> u32 { rlwinm(ra, rs, 32 - n, n, 31) }
pub fn rldicl(ra: Reg, rs: Reg, sh: u32, mb: u32) -> u32 { md(rs, ra, sh, mb, 0, false) }
pub fn rldicr(ra: Reg, rs: Reg, sh: u32, me: u32) -> u32 { md(rs, ra, sh, me, 1, false) }
pub fn rldic(ra: Reg, rs: Reg, sh: u32, mb: u32) -> u32 { md(rs, ra, sh, mb, 2, false) }
pub fn rldimi(ra: Reg, rs: Reg, sh: u32, mb: u32) -> u32 { md(rs, ra, sh, mb, 3, false) }
pub fn sldi(ra: Reg, rs: Reg, n: u32) -> u32 { rldicr(ra, rs, n, 63 - n) }
pub fn srdi(ra: Reg, rs: Reg, n: u32) -> u32 { rldicl(ra, rs, 64 - n, n) }

pub fn lbz(rt: Reg, ra: Reg, dd: i16) -> u32 { d(34, rt, ra, dd as u16) }
pub fn lhz(rt: Reg, ra: Reg, dd: i16) -> u32 { d(40, rt, ra, dd as u16) }
pub fn lha(rt: Reg, ra: Reg, dd: i16) -> u32 { d(42, rt, ra, dd as u16) }
pub fn lwz(rt: Reg, ra: Reg, dd: i16) -> u32 { d(32, rt, ra, dd as u16) }
pub fn lwzu(rt: Reg, ra: Reg, dd: i16) -> u32 { d(33, rt, ra, dd as u16) }
pub fn stb(rs: Reg, ra: Reg, dd: i16) -> u32 { d(38, rs, ra, dd as u16) }
pub fn sth(rs: Reg, ra: Reg, dd: i16) -> u32 { d(44, rs, ra, dd as u16) }
pub fn stw(rs: Reg, ra: Reg, dd: i16) -> u32 { d(36, rs, ra, dd as u16) }
pub fn stwu(rs: Reg, ra: Reg, dd: i16) -> u32 { d(37, rs, ra, dd as u16) }
pub fn ld(rt: Reg, ra: Reg, ds: i16) -> u32 { d(58, rt, ra, (ds as u16) & 0xFFFC) }
pub fn ldu(rt: Reg, ra: Reg, ds: i16) -> u32 { d(58, rt, ra, ((ds as u16) & 0xFFFC) | 1) }
pub fn lwa(rt: Reg, ra: Reg, ds: i16) -> u32 { d(58, rt, ra, ((ds as u16) & 0xFFFC) | 2) }
pub fn std(rs: Reg, ra: Reg, ds: i16) -> u32 { d(62, rs, ra, (ds as u16) & 0xFFFC) }
pub fn stdu(rs: Reg, ra: Reg, ds: i16) -> u32 { d(62, rs, ra, ((ds as u16) & 0xFFFC) | 1) }
pub fn lmw(rt: Reg, ra: Reg, dd: i16) -> u32 { d(46, rt, ra, dd as u16) }
pub fn stmw(rs: Reg, ra: Reg, dd: i16) -> u32 { d(47, rs, ra, dd as u16) }
pub fn lwzx(rt: Reg, ra: Reg, rb: Reg) -> u32 { x(31, rt, ra, rb, 23, false) }
pub fn ldx(rt: Reg, ra: Reg, rb: Reg) -> u32 { x(31, rt, ra, rb, 21, false) }
pub fn stwx(rs: Reg, ra: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 151, false) }
pub fn lwbrx(rt: Reg, ra: Reg, rb: Reg) -> u32 { x(31, rt, ra, rb, 534, false) }
pub fn stwbrx(rs: Reg, ra: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 662, false) }
pub fn lwarx(rt: Reg, ra: Reg, rb: Reg) -> u32 { x(31, rt, ra, rb, 20, false) }
pub fn stwcx_(rs: Reg, ra: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 150, true) }
pub fn ldarx(rt: Reg, ra: Reg, rb: Reg) -> u32 { x(31, rt, ra, rb, 84, false) }
pub fn stdcx_(rs: Reg, ra: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 214, true) }
pub fn dcbz(ra: Reg, rb: Reg) -> u32 { x(31, 0, ra, rb, 1014, false) }
pub fn dcbz128(ra: Reg, rb: Reg) -> u32 { x(31, 1, ra, rb, 1014, false) }
pub fn lfd(frt: Reg, ra: Reg, dd: i16) -> u32 { d(50, frt, ra, dd as u16) }
pub fn lfs(frt: Reg, ra: Reg, dd: i16) -> u32 { d(48, frt, ra, dd as u16) }
pub fn stfd(frs: Reg, ra: Reg, dd: i16) -> u32 { d(54, frs, ra, dd as u16) }
pub fn stfs(frs: Reg, ra: Reg, dd: i16) -> u32 { d(52, frs, ra, dd as u16) }

/// Branch by a byte offset.
pub fn b(off: i32) -> u32 { (18 << 26) | (off as u32 & 0x03FF_FFFC) }
pub fn bl(off: i32) -> u32 { b(off) | 1 }
pub fn ba(target: u32) -> u32 { b(target as i32) | 2 }
pub fn bc(bo: u32, bi: u32, off: i16) -> u32 { (16 << 26) | (bo << 21) | (bi << 16) | (off as u16 as u32 & 0xFFFC) }
pub fn bclr(bo: u32, bi: u32, lk: bool) -> u32 { x(19, bo, bi, 0, 16, lk) }
pub fn bcctr(bo: u32, bi: u32, lk: bool) -> u32 { x(19, bo, bi, 0, 528, lk) }
pub fn blr() -> u32 { bclr(20, 0, false) }
pub fn bctr() -> u32 { bcctr(20, 0, false) }
pub fn bctrl() -> u32 { bcctr(20, 0, true) }
/// beq / bne / blt / bgt etc. in CR field `crf`.
pub fn beq(crf: u32, off: i16) -> u32 { bc(12, crf * 4 + 2, off) }
pub fn bne(crf: u32, off: i16) -> u32 { bc(4, crf * 4 + 2, off) }
pub fn blt(crf: u32, off: i16) -> u32 { bc(12, crf * 4, off) }
pub fn bgt(crf: u32, off: i16) -> u32 { bc(12, crf * 4 + 1, off) }
pub fn bdnz(off: i16) -> u32 { bc(16, 0, off) }
pub fn crxor(bt: u32, ba: u32, bb: u32) -> u32 { x(19, bt, ba, bb, 193, false) }
pub fn cror(bt: u32, ba: u32, bb: u32) -> u32 { x(19, bt, ba, bb, 449, false) }
pub fn mcrf(bf: u32, bfa: u32) -> u32 { x(19, bf << 2, bfa << 2, 0, 0, false) }

fn spr_field(n: u32) -> u32 { ((n & 31) << 5) | (n >> 5) }
pub fn mfspr(rt: Reg, n: u32) -> u32 { x(31, rt, 0, 0, 339, false) | (spr_field(n) << 11) }
pub fn mtspr(n: u32, rs: Reg) -> u32 { x(31, rs, 0, 0, 467, false) | (spr_field(n) << 11) }
pub fn mflr(rt: Reg) -> u32 { mfspr(rt, 8) }
pub fn mtlr(rs: Reg) -> u32 { mtspr(8, rs) }
pub fn mtctr(rs: Reg) -> u32 { mtspr(9, rs) }
pub fn mfctr(rt: Reg) -> u32 { mfspr(rt, 9) }
pub fn mftb(rt: Reg) -> u32 { x(31, rt, 0, 0, 371, false) | (spr_field(268) << 11) }
pub fn mfcr(rt: Reg) -> u32 { x(31, rt, 0, 0, 19, false) }
pub fn mtcrf(fxm: u32, rs: Reg) -> u32 { (31 << 26) | (rs << 21) | (fxm << 12) | (144 << 1) }
pub fn mfmsr(rt: Reg) -> u32 { x(31, rt, 0, 0, 83, false) }
pub fn mtmsrd(rs: Reg, l: bool) -> u32 { x(31, rs, l as u32, 0, 178, false) }
pub fn rfid() -> u32 { x(19, 0, 0, 0, 18, false) }
pub fn sc(lev: u32) -> u32 { (17 << 26) | (lev << 5) | 2 }
pub fn tw(to: u32, ra: Reg, rb: Reg) -> u32 { x(31, to, ra, rb, 4, false) }
pub fn twi(to: u32, ra: Reg, si: i16) -> u32 { d(3, to, ra, si as u16) }
pub fn sync() -> u32 { x(31, 0, 0, 0, 598, false) }
pub fn isync() -> u32 { x(19, 0, 0, 0, 150, false) }
pub fn lswi(rt: Reg, ra: Reg, nb: u32) -> u32 { x(31, rt, ra, nb, 597, false) }
pub fn stswi(rs: Reg, ra: Reg, nb: u32) -> u32 { x(31, rs, ra, nb, 725, false) }
pub fn lswx(rt: Reg, ra: Reg, rb: Reg) -> u32 { x(31, rt, ra, rb, 533, false) }
pub fn stswx(rs: Reg, ra: Reg, rb: Reg) -> u32 { x(31, rs, ra, rb, 661, false) }
