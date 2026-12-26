//! Instruction-level tests. Each test assembles a few instructions into RAM,
//! runs them, and checks architectural state.

use xe_cpu::asm::*;
use xe_cpu::{Bus, BusFault, FlatRam, Halt, Thread, msr, spr};

const CODE: u64 = 0x1000;
const DATA: u64 = 0x8000;

fn run_prog(t: &mut Thread, prog: &[u32]) -> FlatRam {
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, prog);
    t.pc = CODE;
    t.run(&mut ram, prog.len() as u64).unwrap();
    ram
}

fn thread() -> Thread {
    let mut t = Thread::new(0);
    t.msr |= msr::FP;
    t
}

/// Run with the given registers preset, return the thread.
fn exec(regs: &[(usize, u64)], prog: &[u32]) -> Thread {
    let mut t = thread();
    for &(r, v) in regs {
        t.gpr[r] = v;
    }
    run_prog(&mut t, prog);
    t
}

#[test]
fn immediates() {
    let t = exec(&[], &[li(3, -2), lis(4, 0x1234), ori(4, 4, 0x5678), addi(5, 3, 10), addis(6, 4, -1)]);
    assert_eq!(t.gpr[3], (-2i64) as u64);
    assert_eq!(t.gpr[4], 0x1234_5678);
    assert_eq!(t.gpr[5], 8);
    assert_eq!(t.gpr[6], 0x1233_5678);
}

#[test]
fn addi_ra0_means_zero() {
    let t = exec(&[(0, 100)], &[addi(3, 0, 5)]);
    assert_eq!(t.gpr[3], 5);
}

#[test]
fn carries_64bit() {
    let t = exec(&[(3, u64::MAX), (4, 1)], &[addc(5, 3, 4), adde(6, 0, 0)]);
    assert_eq!(t.gpr[5], 0);
    assert_eq!(t.gpr[6], 1); // 0 + 0 + CA
    assert!(!t.xer.ca);
}

#[test]
fn carries_32bit_mode() {
    let mut t = thread();
    t.msr &= !msr::SF;
    t.gpr[3] = 0xFFFF_FFFF;
    t.gpr[4] = 1;
    run_prog(&mut t, &[addc(5, 3, 4)]);
    assert!(t.xer.ca, "carry out of bit 32 in 32-bit mode");
    assert_eq!(t.gpr[5] & 0xFFFF_FFFF, 0);
}

#[test]
fn subtract_family() {
    let t = exec(&[(3, 10), (4, 3)], &[subf(5, 4, 3), subfc(6, 3, 4), neg(7, 4), subfic(8, 4, 100)]);
    assert_eq!(t.gpr[5], 7);
    assert_eq!(t.gpr[6] as i64, -7);
    assert_eq!(t.gpr[7] as i64, -3);
    assert_eq!(t.gpr[8], 97);
    assert!(t.xer.ca, "subfic 100-3 has no borrow, so CA=1");
}

#[test]
fn subfe_borrow_chain() {
    // 128-bit 0x1_0000000000000000 - 1 = 0x0_FFFFFFFFFFFFFFFF
    let t = exec(&[(3, 0), (4, 1), (5, 1), (6, 0)], &[subfc(7, 5, 3), subfe(8, 6, 4)]);
    assert_eq!(t.gpr[7], u64::MAX);
    assert_eq!(t.gpr[8], 0);
}

#[test]
fn overflow_and_record() {
    let t = exec(&[(3, i64::MAX as u64), (4, 1)], &[addo_(5, 3, 4)]);
    assert!(t.xer.ov && t.xer.so);
    // Result is negative: CR0 = LT | SO
    assert_eq!(t.cr_field(0), 0b1001);
}

#[test]
fn nego_overflow() {
    let t = exec(&[(3, i64::MIN as u64)], &[nego(4, 3)]);
    assert!(t.xer.ov);
}

#[test]
fn multiply() {
    let t = exec(
        &[(3, (-3i64) as u64), (4, 7), (5, 0xFFFF_FFFF), (6, u64::MAX)],
        &[mullw(7, 3, 4), mulhwu(8, 5, 5), mulhw(9, 3, 4), mulld(10, 3, 4), mulhdu(11, 6, 6), mulhd(12, 6, 6), mulli(13, 4, -2)],
    );
    assert_eq!(t.gpr[7] as i64, -21);
    assert_eq!(t.gpr[8], 0xFFFF_FFFE);
    assert_eq!(t.gpr[9] as i64, -1);
    assert_eq!(t.gpr[10] as i64, -21);
    assert_eq!(t.gpr[11], u64::MAX - 1);
    assert_eq!(t.gpr[12], 0);
    assert_eq!(t.gpr[13] as i64, -14);
}

#[test]
fn mullwo_overflow() {
    let t = exec(&[(3, 0x10000), (4, 0x10000)], &[mullwo(5, 3, 4)]);
    assert!(t.xer.ov);
    assert_eq!(t.gpr[5], 0x1_0000_0000);
}

#[test]
fn divide() {
    let t = exec(&[(3, (-7i64) as u64), (4, 2), (5, 0xFFFF_FFFF)], &[divw(6, 3, 4), divwu(7, 5, 4), divd(8, 3, 4), divdu(9, 3, 4)]);
    assert_eq!(t.gpr[6] as i64, -3);
    assert_eq!(t.gpr[7], 0x7FFF_FFFF);
    assert_eq!(t.gpr[8] as i64, -3);
    assert_eq!(t.gpr[9], u64::MAX / 2 - 3 + 1 - 1);
}

#[test]
fn divide_by_zero_sets_ov() {
    let t = exec(&[(3, 5), (4, 0)], &[divwo(5, 3, 4)]);
    assert!(t.xer.ov && t.xer.so);
}

#[test]
fn logical() {
    let t = exec(
        &[(3, 0xF0F0), (4, 0xFF00)],
        &[and(5, 3, 4), or(6, 3, 4), xor(7, 3, 4), andc(8, 3, 4), nor(9, 3, 4), nand(10, 3, 4), eqv(11, 3, 4), orc(12, 3, 4)],
    );
    assert_eq!(t.gpr[5], 0xF000);
    assert_eq!(t.gpr[6], 0xFFF0);
    assert_eq!(t.gpr[7], 0x0FF0);
    assert_eq!(t.gpr[8], 0x00F0);
    assert_eq!(t.gpr[9], !0xFFF0);
    assert_eq!(t.gpr[10], !0xF000);
    assert_eq!(t.gpr[11], !0x0FF0);
    assert_eq!(t.gpr[12], 0xF0F0 | !0xFF00);
}

#[test]
fn andi_records() {
    let t = exec(&[(3, 0x10)], &[andi_(4, 3, 0x0F)]);
    assert_eq!(t.gpr[4], 0);
    assert_eq!(t.cr_field(0), 0b0010);
}

#[test]
fn shifts_32() {
    let t = exec(&[(3, 0x8000_0001), (4, 4), (5, 40)], &[slw(6, 3, 4), srw(7, 3, 4), slw(8, 3, 5), sraw(9, 3, 4), srawi(10, 3, 1)]);
    assert_eq!(t.gpr[6], 0x10);
    assert_eq!(t.gpr[7], 0x0800_0000);
    assert_eq!(t.gpr[8], 0);
    assert_eq!(t.gpr[9], 0xFFFF_FFFF_F800_0000);
    assert_eq!(t.gpr[10], 0xFFFF_FFFF_C000_0000);
    assert!(t.xer.ca, "srawi lost a 1 bit from a negative value");
}

#[test]
fn shifts_64() {
    let t = exec(
        &[(3, 0x8000_0000_0000_0001), (4, 4), (5, 64)],
        &[sld(6, 3, 4), srd(7, 3, 4), srd(8, 3, 5), srad(9, 3, 4), sradi(10, 3, 63), sradi(11, 3, 33)],
    );
    assert_eq!(t.gpr[6], 0x10);
    assert_eq!(t.gpr[7], 0x0800_0000_0000_0000);
    assert_eq!(t.gpr[8], 0);
    assert_eq!(t.gpr[9], 0xF800_0000_0000_0000);
    assert_eq!(t.gpr[10], u64::MAX);
    assert_eq!(t.gpr[11], 0xFFFF_FFFF_C000_0000);
}

#[test]
fn rotates_32() {
    let t = exec(
        &[(3, 0x1234_5678), (4, 0xFFFF_FFFF), (5, 8)],
        &[rlwinm(6, 3, 8, 24, 31), slwi(7, 3, 4), srwi(8, 3, 4), rlwimi(4, 3, 0, 16, 23), rlwnm(9, 3, 5, 0, 31)],
    );
    assert_eq!(t.gpr[6], 0x12);
    assert_eq!(t.gpr[7], 0x2345_6780);
    assert_eq!(t.gpr[8], 0x0123_4567);
    assert_eq!(t.gpr[4], 0xFFFF_56FF);
    assert_eq!(t.gpr[9], 0x3456_7812);
}

#[test]
fn rotates_64() {
    let t = exec(
        &[(3, 0x0123_4567_89AB_CDEF), (4, 0xFFFF_FFFF_FFFF_FFFF)],
        &[sldi(5, 3, 32), srdi(6, 3, 32), rldicl(7, 3, 0, 48), rldic(8, 3, 8, 48), rldimi(4, 3, 32, 0)],
    );
    assert_eq!(t.gpr[5], 0x89AB_CDEF_0000_0000);
    assert_eq!(t.gpr[6], 0x0123_4567);
    assert_eq!(t.gpr[7], 0xCDEF);
    assert_eq!(t.gpr[8], 0xEF00);
    assert_eq!(t.gpr[4], 0x89AB_CDEF_FFFF_FFFF);
}

#[test]
fn count_and_extend() {
    let t = exec(
        &[(3, 0x80), (4, 0x8000), (5, 0x8000_0000)],
        &[cntlzw(6, 3), cntlzd(7, 3), extsb(8, 3), extsh(9, 4), extsw(10, 5), cntlzw(11, 0)],
    );
    assert_eq!(t.gpr[6], 24);
    assert_eq!(t.gpr[7], 56);
    assert_eq!(t.gpr[8], 0xFFFF_FFFF_FFFF_FF80);
    assert_eq!(t.gpr[9], 0xFFFF_FFFF_FFFF_8000);
    assert_eq!(t.gpr[10], 0xFFFF_FFFF_8000_0000);
    assert_eq!(t.gpr[11], 32);
}

#[test]
fn compares() {
    let t = exec(
        &[(3, (-1i64) as u64), (4, 1), (5, 0xFFFF_FFFF)],
        &[cmpw(0, 3, 4), cmplw(1, 3, 4), cmpwi(2, 4, 1), cmpd(3, 5, 4), cmpw(4, 5, 4), cmpldi(5, 5, 0xFFFF)],
    );
    assert_eq!(t.cr_field(0), 0b1000); // -1 < 1
    assert_eq!(t.cr_field(1), 0b0100); // 0xFFFFFFFF > 1 unsigned
    assert_eq!(t.cr_field(2), 0b0010);
    assert_eq!(t.cr_field(3), 0b0100); // 64-bit: 0xFFFFFFFF > 1
    assert_eq!(t.cr_field(4), 0b1000); // 32-bit: -1 < 1
    assert_eq!(t.cr_field(5), 0b0100);
}

#[test]
fn loads_and_stores() {
    let mut t = thread();
    t.gpr[3] = DATA;
    t.gpr[4] = 0x1122_3344_5566_8788;
    let ram = run_prog(
        &mut t,
        &[
            std(4, 3, 0),
            lwz(5, 3, 0),
            lhz(6, 3, 6),
            lha(7, 3, 6),
            lbz(8, 3, 7),
            lwa(9, 3, 4),
            ld(10, 3, 0),
            stw(4, 3, 16),
            sth(4, 3, 20),
            stb(4, 3, 22),
        ],
    );
    assert_eq!(t.gpr[5], 0x1122_3344);
    assert_eq!(t.gpr[6], 0x8788);
    assert_eq!(t.gpr[7], 0xFFFF_FFFF_FFFF_8788);
    assert_eq!(t.gpr[8], 0x88);
    assert_eq!(t.gpr[9], 0x5566_8788);
    assert_eq!(t.gpr[10], 0x1122_3344_5566_8788);
    assert_eq!(&ram.mem[DATA as usize + 16..DATA as usize + 23], &[0x55, 0x66, 0x87, 0x88, 0x87, 0x88, 0x88]);
}

#[test]
fn update_forms() {
    let mut t = thread();
    t.gpr[1] = DATA + 0x100;
    t.gpr[3] = 0xAABB_CCDD;
    let ram = run_prog(&mut t, &[stwu(3, 1, -16), lwzu(4, 1, 0), stdu(3, 1, -8)]);
    assert_eq!(t.gpr[1], DATA + 0x100 - 24);
    assert_eq!(t.gpr[4], 0xAABB_CCDD);
    assert_eq!(&ram.mem[(DATA + 0xF0) as usize..(DATA + 0xF4) as usize], &[0xAA, 0xBB, 0xCC, 0xDD]);
}

#[test]
fn indexed_and_byte_reversed() {
    let mut t = thread();
    t.gpr[3] = DATA;
    t.gpr[4] = 8;
    t.gpr[5] = 0x0102_0304;
    run_prog(&mut t, &[stwx(5, 3, 4), lwzx(6, 3, 4), lwbrx(7, 3, 4), stwbrx(5, 3, 0), lwzx(8, 3, 0)]);
    assert_eq!(t.gpr[6], 0x0102_0304);
    assert_eq!(t.gpr[7], 0x0403_0201);
    assert_eq!(t.gpr[8], 0x0403_0201);
}

#[test]
fn load_store_multiple() {
    let mut t = thread();
    t.gpr[1] = DATA;
    for r in 29..32 {
        t.gpr[r] = r as u64 * 0x1111;
    }
    run_prog(&mut t, &[stmw(29, 1, 0), li(29, 0), li(30, 0), li(31, 0), lmw(29, 1, 0)]);
    assert_eq!(t.gpr[29], 29 * 0x1111);
    assert_eq!(t.gpr[31], 31 * 0x1111);
}

#[test]
fn reservations() {
    let mut t = thread();
    t.gpr[3] = DATA;
    t.gpr[5] = 42;
    // Success path, then a stwcx. without a reservation fails.
    run_prog(&mut t, &[lwarx(4, 0, 3), stwcx_(5, 0, 3), mfcr(6), stwcx_(5, 0, 3), mfcr(7)]);
    assert_eq!((t.gpr[6] >> 28) & 0xF, 0b0010);
    assert_eq!((t.gpr[7] >> 28) & 0xF, 0b0000);
}

/// Only other processors' stores end a reservation.
#[test]
fn a_store_of_ones_own_keeps_the_reservation() {
    let mut t = thread();
    t.gpr[3] = DATA;
    t.gpr[5] = 42;
    run_prog(&mut t, &[ldarx(4, 0, 3), std(5, 3, 8), stdcx_(5, 0, 3), mfcr(6)]);
    assert_eq!((t.gpr[6] >> 28) & 0xF, 0b0010);
}

#[test]
fn dcbz_zeroes_the_whole_128_byte_line() {
    for insn in [dcbz(0, 3), dcbz128(0, 3)] {
        let mut ram = FlatRam::new(0, 0x10000);
        ram.mem[DATA as usize..DATA as usize + 0x180].fill(0xFF);
        let mut t = thread();
        t.gpr[3] = DATA + 0x80 + 0x24;
        ram.load_words(CODE, &[insn]);
        t.pc = CODE;
        t.run(&mut ram, 1).unwrap();
        let line = |n: usize| &ram.mem[DATA as usize + 0x80 * n..DATA as usize + 0x80 * (n + 1)];
        assert!(line(1).iter().all(|&b| b == 0));
        assert!(line(0).iter().chain(line(2)).all(|&b| b == 0xFF));
    }
}

#[test]
fn tlb_slots_evict_and_the_hint_rotates_ways() {
    let mut t = thread();
    // Refill one congruence class the way the hypervisor does: way from
    // the hint, then index, real page, virtual page.
    let refill = [mfspr(5, 946), or(5, 5, 6), mtspr(947, 5), mtspr(949, 7), mtspr(948, 8)];
    t.gpr[6] = 0x3 << 4;
    for n in 1..=5u64 {
        t.gpr[7] = n << 16;
        t.gpr[8] = n << 7 | 5; // valid, large (64 KB)
        run_prog(&mut t, &refill);
    }
    let mapped: Vec<u64> = t.tlb.entries().iter().map(|e| e.pa >> 16).collect();
    assert_eq!(mapped, [2, 3, 4, 5], "four ways: the fifth load replaces the first");
}

/// XeLL's refill takes the whole hint as the index, and adds no address bits
/// of its own.
#[test]
fn the_hint_names_the_class_of_the_page_that_missed() {
    let ea = 0x8123_5678u64;
    for large in [true, false] {
        let size = if large { 0x1_0000 } else { 0x1000 };
        let mut t = thread();
        t.slb.push(xe_cpu::SlbEntry { index: 0, esid: 8, vsid: 8, flags: if large { 0x100 } else { 0 } });
        let mut ram = FlatRam::new(0, 0x10000);
        ram.load_words(CODE, &[lwz(4, 3, 0)]);
        ram.load_words(DATA, &[mfspr(5, 946), mtspr(947, 5), mtspr(949, 7), mtspr(948, 8)]);
        t.gpr[3] = ea;
        t.gpr[7] = 0x5_0000;
        t.gpr[8] = ea >> 23 << 7 | if large { 5 } else { 1 };
        t.pc = CODE;
        t.msr |= msr::DR;
        t.step(&mut ram).unwrap();
        assert_eq!(t.pc, 0x300);
        t.pc = DATA;
        t.run(&mut ram, 4).unwrap();
        let e = t.tlb.entries()[0];
        // A 4 KB page keeps bits 20..23 only in the index.
        let expect = if large { ea } else { ea & !0x70_0000 };
        assert_eq!((e.ea, e.size, e.pa), (expect & !(size - 1), size, 0x5_0000), "large: {large}");
    }
}

/// EA 0x2000 -> 0x4000 and EA 0x3000 -> 0x9000: neighbours in effective
/// space, apart in real memory.
fn split_pages(t: &mut Thread) {
    t.msr |= msr::DR;
    t.tlb.push(xe_cpu::TlbEntry::window(0x2000, 0x1000, 0x4000));
    t.tlb.push(xe_cpu::TlbEntry::window(0x3000, 0x1000, 0x9000));
}

#[test]
fn accesses_crossing_a_page_translate_both_pages() {
    let mut ram = FlatRam::new(0, 0x10000);
    ram.mem[0x4FFE..0x5002].copy_from_slice(&[0x11, 0x22, 0xEE, 0xEE]);
    ram.mem[0x9000..0x9002].copy_from_slice(&[0x33, 0x44]);
    let mut t = thread();
    split_pages(&mut t);
    t.gpr[4] = 0x2FFE;
    t.gpr[5] = 0xAABB_CCDD;
    ram.load_words(CODE, &[lwz(3, 4, 0), stw(5, 4, 0)]);
    t.pc = CODE;
    t.run(&mut ram, 2).unwrap();
    assert_eq!(t.gpr[3], 0x1122_3344);
    assert_eq!(ram.mem[0x4FFE..0x5002], [0xAA, 0xBB, 0xEE, 0xEE]);
    assert_eq!(ram.mem[0x9000..0x9002], [0xCC, 0xDD]);
}

#[test]
fn store_faulting_on_its_second_page_writes_nothing() {
    let mut ram = FlatRam::new(0, 0x10000);
    let mut t = thread();
    split_pages(&mut t);
    t.tlb_invalidate(0x3000);
    t.gpr[4] = 0x2FFE;
    t.gpr[5] = 0xAABB_CCDD;
    ram.load_words(CODE, &[stw(5, 4, 0)]);
    t.pc = CODE;
    t.run(&mut ram, 1).unwrap();
    assert_eq!(t.pc, 0x300);
    assert_eq!(t.sprs[spr::DAR as usize], 0x3000);
    assert_eq!(ram.mem[0x4FFE..0x5000], [0, 0]);
}

#[test]
fn string_loads_and_stores() {
    let mut ram = FlatRam::new(0, 0x10000);
    ram.mem[DATA as usize..DATA as usize + 7].copy_from_slice(b"abcdefg");
    let mut t = thread();
    t.gpr[4] = DATA;
    t.gpr[6] = DATA + 0x100;
    t.gpr[31] = u64::MAX;
    t.xer.bc = 5;
    // Registers wrap from r31 to r0.
    ram.load_words(CODE, &[lswi(31, 4, 7), stswi(31, 6, 7), lswx(10, 0, 4), stswx(10, 6, 7)]);
    t.gpr[7] = 0x10;
    t.pc = CODE;
    t.run(&mut ram, 4).unwrap();
    assert_eq!(t.gpr[31], 0x6162_6364);
    assert_eq!(t.gpr[0], 0x6566_6700);
    assert_eq!(&ram.mem[DATA as usize + 0x100..DATA as usize + 0x108], b"abcdefg\0");
    assert_eq!((t.gpr[10], t.gpr[11]), (0x6162_6364, 0x6500_0000));
    assert_eq!(&ram.mem[DATA as usize + 0x110..DATA as usize + 0x116], b"abcde\0");
}

#[test]
fn branch_and_link() {
    // 0: bl +12 ; 4: li r3,1 ; 8: b +8 ; 12: li r4,2 ; 16: blr (returns to 4)
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, &[bl(12), li(3, 1), b(12), li(4, 2), blr(), nop()]);
    let mut t = thread();
    t.pc = CODE;
    t.run(&mut ram, 5).unwrap();
    assert_eq!(t.gpr[3], 1);
    assert_eq!(t.gpr[4], 2);
    assert_eq!(t.pc, CODE + 20);
}

#[test]
fn bdnz_loop() {
    // r3 = sum of 1..=10
    let prog = [li(3, 0), li(4, 10), mtctr(4), add(3, 3, 4), addi(4, 4, -1), bdnz(-8), nop()];
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, &prog);
    let mut t = thread();
    t.pc = CODE;
    while t.pc != CODE + 24 {
        t.step(&mut ram).unwrap();
    }
    assert_eq!(t.gpr[3], 55);
    assert_eq!(t.ctr, 0);
}

#[test]
fn conditional_branches() {
    let prog = [cmpwi(0, 3, 5), beq(0, 12), li(4, 1), b(8), li(4, 2), cmpwi(7, 3, 9), blt(7, 8), li(5, 1), nop()];
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, &prog);
    let mut t = thread();
    t.gpr[3] = 5;
    t.pc = CODE;
    while t.pc != CODE + 32 {
        t.step(&mut ram).unwrap();
    }
    assert_eq!(t.gpr[4], 2);
    assert_eq!(t.gpr[5], 0, "blt taken, li skipped");
}

#[test]
fn bctrl_and_mflr() {
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, &[mtctr(3), bctrl(), mflr(5)]);
    ram.load_words(0x2000, &[mflr(4), mtlr(4), blr()]);
    let mut t = thread();
    t.gpr[3] = 0x2000;
    t.pc = CODE;
    t.run(&mut ram, 6).unwrap();
    assert_eq!(t.gpr[4], CODE + 8);
    assert_eq!(t.gpr[5], CODE + 8);
}

#[test]
fn cr_ops() {
    let mut t = thread();
    t.cr = 0x8000_0000; // cr0.lt
    run_prog(&mut t, &[cror(6, 0, 1), crxor(0, 0, 0), mcrf(7, 1)]);
    assert!(t.cr_bit(6));
    assert!(!t.cr_bit(0));
    assert_eq!(t.cr_field(7), t.cr_field(1));
}

#[test]
fn mtcrf_mfcr() {
    let t = exec(&[(3, 0x1234_5678)], &[mtcrf(0x81, 3), mfcr(4)]);
    assert_eq!(t.gpr[4], 0x1000_0008);
}

#[test]
fn sprs() {
    let t = exec(
        &[(3, 0x1234), (4, 0x2000_0000_0000)],
        &[mtspr(spr::SPRG0, 3), mfspr(5, spr::SPRG0), mtspr(spr::HSPRG0, 4), mfspr(6, spr::PVR), mtctr(3), mfctr(7)],
    );
    assert_eq!(t.gpr[5], 0x1234);
    assert_eq!(t.sprs[spr::HSPRG0 as usize], 0x2000_0000_0000);
    assert_eq!(t.gpr[6], 0x0071_0200);
    assert_eq!(t.gpr[7], 0x1234);
}

#[test]
fn syscall_and_rfid() {
    // sc at CODE; handler at 0xC00 increments r3 and returns.
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, &[sc(0), li(4, 7)]);
    ram.load_words(0xC00, &[addi(3, 3, 1), rfid()]);
    let mut t = thread();
    t.msr |= msr::EE;
    t.pc = CODE;
    t.step(&mut ram).unwrap();
    assert_eq!(t.pc, 0xC00);
    assert_eq!(t.sprs[spr::SRR0 as usize], CODE + 4);
    assert_eq!(t.msr & msr::EE, 0, "interrupts disable EE");
    t.run(&mut ram, 3).unwrap();
    assert_eq!(t.gpr[3], 1);
    assert_eq!(t.gpr[4], 7);
    assert_ne!(t.msr & msr::EE, 0, "rfid restored EE");
}

#[test]
fn hypercall_sets_hv() {
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, &[sc(1)]);
    let mut t = thread();
    t.msr &= !msr::HV;
    t.pc = CODE;
    t.step(&mut ram).unwrap();
    assert_ne!(t.msr & msr::HV, 0);
    assert_eq!(t.pc, 0xC00);
}

#[test]
fn trap_takes_program_interrupt() {
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, &[twi(4, 3, 5)]); // trap if r3 == 5
    let mut t = thread();
    t.gpr[3] = 5;
    t.pc = CODE;
    t.step(&mut ram).unwrap();
    assert_eq!(t.pc, 0x700);
    assert_eq!(t.sprs[spr::SRR0 as usize], CODE);
    assert_ne!(t.sprs[spr::SRR1 as usize] & (1 << 17), 0);
}

#[test]
fn privileged_in_problem_state() {
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, &[mfmsr(3)]);
    let mut t = thread();
    t.msr |= msr::PR;
    t.pc = CODE;
    t.step(&mut ram).unwrap();
    assert_eq!(t.pc, 0x700);
    assert_ne!(t.sprs[spr::SRR1 as usize] & (1 << 18), 0);
}

#[test]
fn hrmor_offsets_real_mode() {
    // With HRMOR = 0x4000, EA 0x1000 fetches from physical 0x5000.
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(0x5000, &[li(3, 9)]);
    let mut t = thread();
    t.sprs[spr::HRMOR as usize] = 0x4000;
    t.context_sync();
    t.pc = 0x1000;
    t.step(&mut ram).unwrap();
    assert_eq!(t.gpr[3], 9);
    // EA with the top bit set bypasses HRMOR.
    ram.load_words(0x1004, &[li(4, 1)]);
    t.pc = 0x8000_0000_0000_1004;
    t.step(&mut ram).unwrap();
    assert_eq!(t.gpr[4], 1);
}

#[test]
fn decrementer_interrupt() {
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, &[nop(), nop()]);
    let mut t = thread();
    t.msr |= msr::EE;
    t.sprs[spr::DEC as usize] = 1;
    t.pc = CODE;
    t.step(&mut ram).unwrap();
    t.tick(2);
    t.step(&mut ram).unwrap();
    assert_eq!(t.pc, 0x900);
    assert_eq!(t.sprs[spr::SRR0 as usize], CODE + 4);
}

#[test]
fn hdec_needs_hdice() {
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, &[nop(), nop(), nop()]);
    let mut t = thread();
    t.msr &= !msr::HV;
    t.sprs[spr::HDEC as usize] = 1;
    t.pc = CODE;
    t.tick(2);
    t.step(&mut ram).unwrap();
    assert_eq!(t.pc, CODE + 4, "HDICE clear: no interrupt");
    t.sprs[spr::LPCR as usize] |= 1;
    t.step(&mut ram).unwrap();
    assert_eq!(t.pc, 0x980);
    assert_eq!(t.sprs[spr::HSRR0 as usize], CODE + 4);
    assert_ne!(t.msr & msr::HV, 0);
}

#[test]
fn fp_load_store() {
    let mut ram = FlatRam::new(0, 0x10000);
    ram.write_u32(DATA, 1.5f32.to_bits()).unwrap();
    ram.load_words(CODE, &[lfs(1, 3, 0), stfd(1, 3, 8), lfd(2, 3, 8), stfs(2, 3, 16)]);
    let mut t = thread();
    t.gpr[3] = DATA;
    t.pc = CODE;
    t.run(&mut ram, 4).unwrap();
    assert_eq!(f64::from_bits(t.fpr[1]), 1.5);
    assert_eq!(ram.read_u64(DATA + 8).unwrap(), 1.5f64.to_bits());
    assert_eq!(ram.read_u32(DATA + 16).unwrap(), 1.5f32.to_bits());
}

#[test]
fn fp_unavailable() {
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, &[lfd(1, 3, 0)]);
    let mut t = Thread::new(0);
    t.pc = CODE;
    t.step(&mut ram).unwrap();
    assert_eq!(t.pc, 0x800);
}

#[test]
fn halts_report_what_was_hit() {
    let mut ram = FlatRam::new(0, 0x10000);
    let mut t = thread();
    t.pc = CODE;
    // Zeroed memory.
    match t.step(&mut ram) {
        Err(Halt::Unimplemented { pc, .. }) => assert_eq!(pc, CODE),
        other => panic!("{other:?}"),
    }
    // Unmapped physical memory.
    t.pc = 0x10_0000;
    assert!(matches!(t.step(&mut ram), Err(Halt::Bus { .. })));
    // Relocation on with no translation: a TLB miss is an instruction
    // storage interrupt ("no translation" in SRR1), not a halt.
    t.pc = CODE;
    t.msr |= msr::IR;
    t.step(&mut ram).unwrap();
    assert_eq!(t.pc, 0x400);
    assert_ne!(t.sprs[spr::SRR1 as usize] & 0x4000_0000, 0);
    assert_eq!(t.sprs[spr::SRR0 as usize], CODE);
}

#[test]
fn data_tlb_miss_reports_dar_and_dsisr() {
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, &[lwz(4, 3, 8), stw(4, 3, 0)]);
    let mut t = thread();
    t.gpr[3] = 0x5000_0000;
    t.pc = CODE;
    t.msr |= msr::DR;
    t.step(&mut ram).unwrap();
    assert_eq!((t.pc, t.sprs[spr::DAR as usize], t.sprs[spr::DSISR as usize]), (0x300, 0x5000_0008, 0x4000_0000));
    assert_eq!(t.sprs[spr::SRR0 as usize], CODE);
    // A store also sets the store bit.
    t.pc = CODE + 4;
    t.msr |= msr::DR;
    t.step(&mut ram).unwrap();
    assert_eq!(t.sprs[spr::DSISR as usize], 0x4200_0000);
}

#[test]
fn software_tlb_load_and_slb_translate() {
    let mut ram = FlatRam::new(0, 0x20000);
    ram.write_u32(0x1_0010, 0x1234_5678).unwrap();
    // Segment 8 -> VSID 0x23, large pages; then a 64 KB page for
    // VA 0x2_3007_0000 (EA 0x8007_0000) at PA 0x1_0000.
    ram.load_words(CODE, &[x(31, 3, 0, 4, 402, false) /* slbmte r3,r4 */, mtspr(spr::TLB_VPN, 5), lwz(6, 7, 0x10)]);
    let mut t = thread();
    t.gpr[3] = (0x23 << 12) | 0x100;
    t.gpr[4] = 0x8000_0000 | 0x0800_0000 | 1;
    t.sprs[spr::TLB_INDEX as usize] = 7 << 4; // class nibble = VA bits 16..20
    t.sprs[spr::TLB_RPN as usize] = 0x1_0000 | 0x192;
    t.gpr[5] = ((0x2_3007_0000u64 >> 23) << 7) | 0x4 | 0x1;
    t.gpr[7] = 0x8007_0000;
    t.pc = CODE;
    t.run(&mut ram, 2).unwrap();
    assert_eq!(t.slb.len(), 1);
    assert_eq!(t.tlb.entries(), [xe_cpu::TlbEntry { ea: 0x2_3007_0000, size: 0x1_0000, pa: 0x1_0000, slot: Some(7 << 4) }]);
    t.msr |= msr::DR;
    t.step(&mut ram).unwrap();
    assert_eq!(t.gpr[6], 0x1234_5678);
}

#[test]
fn tlb_window_translates_and_tlbiel_drops_it() {
    let mut ram = FlatRam::new(0, 0x10000);
    // EA 0x0200_0000.. maps to PA 0x4000..
    ram.load_words(0x4000, &[li(3, 1), x(31, 0, 0, 4, 274, false) /* tlbiel r4 */, nop()]);
    let mut t = thread();
    t.msr |= msr::IR;
    t.tlb.push(xe_cpu::TlbEntry::window(0x0200_0000, 0x1000, 0x4000));
    t.gpr[4] = 0x0200_0000;
    t.pc = 0x0200_0000;
    t.run(&mut ram, 2).unwrap();
    assert_eq!(t.gpr[3], 1);
    assert!(t.tlb.is_empty());
    t.step(&mut ram).unwrap();
    assert_eq!(t.pc, 0x400, "the next fetch misses");
}

#[test]
fn thirty_two_bit_mode_truncates_addresses() {
    let mut ram = FlatRam::new(0, 0x10000);
    ram.write_u32(DATA, 0xCAFE_F00D).unwrap();
    ram.load_words(CODE, &[lwz(4, 3, 0), b(-4)]);
    let mut t = thread();
    t.msr &= !msr::SF;
    t.gpr[3] = 0xFFFF_FFFF_0000_0000 | DATA;
    t.pc = CODE;
    t.run(&mut ram, 2).unwrap();
    assert_eq!(t.gpr[4], 0xCAFE_F00D);
    assert_eq!(t.pc, CODE);
}

#[test]
fn hrmor_write_reaches_fetch_only_after_sync() {
    // mtspr hrmor; then the next instruction still comes from the old
    // mapping; after isync fetch uses the new one.
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, &[mtspr(spr::HRMOR, 3), li(4, 1), isync(), li(5, 1)]);
    ram.load_words(0x4000 | (CODE + 12), &[li(5, 2)]);
    let mut t = thread();
    t.gpr[3] = 0x4000;
    t.pc = CODE;
    t.run(&mut ram, 4).unwrap();
    assert_eq!(t.gpr[4], 1, "fetched from the old mapping");
    assert_eq!(t.gpr[5], 2, "after isync, fetched through the new HRMOR");
}

#[test]
fn the_tlb_index_knows_entries_of_every_size() {
    let entry = |ea, size| xe_cpu::TlbEntry::window(ea, size, 0);
    let all = [
        entry(0x7000, 0x1000),
        entry(0x9_0000, 0x1_0000),
        entry(0x300_0000, 0x100_0000),
        entry(0x2_0800, 0x2000), // no size the hardware has
    ];
    let at = [0x7000, 0x9_8000, 0x3FF_F000, 0x2_1000];
    let mut t = thread();
    let index = t.tlb.index().clone();
    for (e, rb) in all.into_iter().zip(at) {
        assert!(index.nothing_for(rb));
        t.tlb.push(e);
        assert!(!index.nothing_for(rb));
        // Another page in the same list.
        t.tlb.push(entry(0x40_7000, 0x1000));
        t.tlb_invalidate(0x40_7000);
        assert!(!index.nothing_for(rb));
        t.tlb_invalidate(rb);
        assert!(index.nothing_for(rb) && t.tlb.is_empty());
    }
    // What the other thread of the core looks at stays right after a tlbia.
    t.tlb.push(all[0]);
    run_prog(&mut t, &[x(31, 0, 0, 0, 370, false)]);
    assert!(index.nothing_for(at[0]) && t.tlb.is_empty());
    t.tlb.push(all[1]);
    assert!(!index.nothing_for(at[1]));
}

#[test]
fn the_tlb_does_what_a_walk_over_a_list_does() {
    use xe_cpu::{Tlb, TlbEntry};
    use xe_state::State;

    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut below = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 16) % n
    };
    let covers = |e: &TlbEntry, ea: u64| ea >= e.ea && ea - e.ea < e.size;
    // Drops from the list what is `gone` and checks that the TLB dropped it too.
    let same = |list: &mut Vec<TlbEntry>, mut dropped: Vec<TlbEntry>, gone: &dyn Fn(&TlbEntry) -> bool| {
        let mut expect: Vec<_> = list.extract_if(.., |e| gone(e)).collect();
        expect.sort_by_key(|e| e.pa);
        dropped.sort_by_key(|e| e.pa);
        assert_eq!(dropped, expect);
    };
    let (mut tlb, mut list) = (Tlb::default(), Vec::<TlbEntry>::new());
    for n in 0..20_000u64 {
        // Few places, some of which share a list, so that pages meet.
        let mut ea = below(3) << 34 | below(2) << 28 | below(3) << 24 | below(3) << 22 | below(4) << 16 | below(16) << 12;
        let slot = Some((below(16) << 4 | 1 << below(4)) as u16);
        let size = [0x1000, 0x1000, 0x1000, 0x1_0000, 0x1_0000, 0x100_0000][below(if n % 512 < 32 { 6 } else { 5 }) as usize];
        // Tells the entries apart.
        let pa = n << 24;
        match below(40) {
            0..24 => {
                let new = TlbEntry { ea: ea & !(size - 1), size, pa, slot };
                same(&mut list, tlb.replace(new), &|e| e.slot == slot || (new.ea < e.ea + e.size && e.ea < new.ea + size));
                list.push(new);
            }
            // From outside, over one that is there: the lookups below then
            // have two to choose from.
            24..28 => {
                if !list.is_empty() {
                    ea = list[below(list.len() as u64) as usize].ea;
                }
                let e = match below(3) {
                    0 => TlbEntry::window(ea.saturating_sub(0x800), 0x2000, pa),
                    1 => TlbEntry::window(ea & !(size - 1), size, pa),
                    _ => TlbEntry { ea: ea & !(size - 1), size, pa, slot },
                };
                tlb.push(e);
                list.push(e);
            }
            28..36 => {
                assert!(!tlb.index().nothing_for(ea) || !list.iter().any(|e| covers(e, ea)));
                same(&mut list, tlb.invalidate(ea), &|e| covers(e, ea));
            }
            36..39 => {
                let class = below(16);
                let rb = class << 12 | 0xC00;
                let held = |e: &TlbEntry| e.slot.is_some_and(|s| s as u64 >> 4 == class);
                assert_eq!(tlb.index().nothing_for(rb), !list.iter().any(held));
                same(&mut list, tlb.invalidate(rb), &held);
                assert!(tlb.index().nothing_for(rb));
            }
            _ if n % 2 == 0 => tlb = tlb.clone(),
            _ => {
                let (mut saved, mut plain) = (Vec::new(), Vec::new());
                tlb.save(&mut saved).unwrap();
                list.save(&mut plain).unwrap();
                assert_eq!(saved, plain);
                tlb.load(&mut &saved[..]).unwrap();
            }
        }
        for ea in [ea, ea + below(0x3000), ea ^ 1 << 22, ea ^ 1 << 34] {
            assert_eq!(tlb.find(ea), list.iter().find(|e| covers(e, ea)));
        }
        assert_eq!(tlb.len(), list.len());
        if n % 64 == 0 {
            assert_eq!(tlb.entries(), list);
        }
    }
}

#[test]
fn the_next_address_is_32_bits_long_once_sf_is_clear() {
    const HIGH: u64 = 1 << 63;
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, &[mtmsrd(3, false)]);
    let mut t = thread();
    t.pc = HIGH | CODE;
    t.gpr[3] = t.msr & !msr::SF;
    t.run(&mut ram, 1).unwrap();
    assert_eq!(t.pc, CODE + 4);
}

#[test]
fn clocks_are_up_to_date_when_read_and_when_set() {
    struct Late(FlatRam);
    impl Bus for Late {
        fn read(&mut self, addr: u64, buf: &mut [u8]) -> Result<(), BusFault> {
            self.0.read(addr, buf)
        }
        fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), BusFault> {
            self.0.write(addr, data)
        }
        fn passed(&mut self) -> u64 {
            100
        }
    }
    let prog = [mftb(4), mfspr(5, spr::TBL_RO), mtspr(spr::DEC, 3), mfspr(6, spr::DEC), mfspr(7, spr::TBL_RO)];
    let mut ram = Late(FlatRam::new(0, 0x10000));
    ram.0.load_words(CODE, &prog);
    let mut t = thread();
    t.pc = CODE;
    t.gpr[3] = 1000;
    t.sprs[spr::DEC as usize] = 0x7FFF_FFFF;
    t.run(&mut ram, prog.len() as u64).unwrap();
    assert_eq!((t.gpr[4], t.gpr[5], t.gpr[6], t.gpr[7]), (100, 200, 900, 500));
}
