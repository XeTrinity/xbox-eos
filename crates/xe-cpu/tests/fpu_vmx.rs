//! Floating point and vector unit tests.

use xe_cpu::{FlatRam, Thread, msr};

const CODE: u64 = 0x1000;

fn run(t: &mut Thread, prog: &[u32]) -> FlatRam {
    let mut ram = FlatRam::new(0, 0x10000);
    ram.load_words(CODE, prog);
    t.pc = CODE;
    t.run(&mut ram, prog.len() as u64).unwrap();
    ram
}

fn thread() -> Thread {
    let mut t = Thread::new(0);
    t.msr |= msr::FP | msr::VMX;
    t
}

fn a_form(op: u32, d: u32, a: u32, b: u32, c: u32, xo: u32) -> u32 {
    (op << 26) | (d << 21) | (a << 16) | (b << 11) | (c << 6) | (xo << 1)
}
fn x_form(op: u32, d: u32, a: u32, b: u32, xo: u32) -> u32 {
    (op << 26) | (d << 21) | (a << 16) | (b << 11) | (xo << 1)
}
fn f(v: f64) -> u64 {
    v.to_bits()
}

#[test]
fn double_arithmetic() {
    let mut t = thread();
    t.fpr[1] = f(1.5);
    t.fpr[2] = f(2.25);
    t.fpr[3] = f(4.0);
    run(
        &mut t,
        &[
            a_form(63, 4, 1, 2, 0, 21),  // fadd f4 = 3.75
            a_form(63, 5, 1, 2, 0, 20),  // fsub f5 = -0.75
            a_form(63, 6, 1, 0, 3, 25),  // fmul f6 = f1*f3 = 6
            a_form(63, 7, 3, 1, 0, 18),  // fdiv f7 = 4/1.5
            a_form(63, 8, 1, 2, 3, 29),  // fmadd f8 = 1.5*4 + 2.25
            a_form(63, 9, 1, 2, 3, 31),  // fnmadd f9 = -(8.25)
            a_form(63, 10, 0, 3, 0, 22), // fsqrt f10 = 2
        ],
    );
    assert_eq!(f64::from_bits(t.fpr[4]), 3.75);
    assert_eq!(f64::from_bits(t.fpr[5]), -0.75);
    assert_eq!(f64::from_bits(t.fpr[6]), 6.0);
    assert_eq!(f64::from_bits(t.fpr[7]), 4.0 / 1.5);
    assert_eq!(f64::from_bits(t.fpr[8]), 8.25);
    assert_eq!(f64::from_bits(t.fpr[9]), -8.25);
    assert_eq!(f64::from_bits(t.fpr[10]), 2.0);
}

#[test]
fn single_rounds() {
    let mut t = thread();
    t.fpr[1] = f(1.0);
    t.fpr[2] = f(3.0);
    run(&mut t, &[a_form(59, 3, 1, 2, 0, 18)]); // fdivs
    assert_eq!(t.fpr[3], ((1.0f32 / 3.0f32) as f64).to_bits());
}

#[test]
fn convert_and_compare() {
    let mut t = thread();
    t.fpr[1] = f(-2.7);
    t.fpr[2] = f(3e10);
    t.fpr[3] = f(f64::NAN);
    run(
        &mut t,
        &[
            x_form(63, 4, 0, 1, 15),     // fctiwz f4 = -2
            x_form(63, 5, 0, 1, 14),     // fctiw (nearest) = -3
            x_form(63, 6, 0, 2, 15),     // saturates
            x_form(63, 7, 0, 2, 815),    // fctidz = 3e10
            x_form(63, 0 << 2, 1, 2, 0), // fcmpu cr0: f1 < f2
            x_form(63, 1 << 2, 1, 3, 0), // fcmpu cr1: unordered
        ],
    );
    assert_eq!(t.fpr[4] as u32, (-2i32) as u32);
    assert_eq!(t.fpr[5] as u32, (-3i32) as u32);
    assert_eq!(t.fpr[6] as u32, 0x7FFF_FFFF);
    assert_eq!(t.fpr[7], 30_000_000_000);
    assert_eq!(t.cr >> 28, 8);
    assert_eq!((t.cr >> 24) & 0xF, 1);
    assert!(t.fpscr & 0x100 != 0, "VXCVI set by the saturating conversion");
}

#[test]
fn fpscr_moves() {
    let mut t = thread();
    t.fpr[1] = 0x0000_0000_0000_0003; // RN = 3
    run(
        &mut t,
        &[
            (63 << 26) | (0xFF << 17) | (1 << 11) | (711 << 1), // mtfsf 0xFF, f1
            x_form(63, 2, 0, 0, 583),                           // mffs f2
        ],
    );
    assert_eq!(t.fpscr & 3, 3);
    assert_eq!(t.fpr[2] & 0xFFFF_FFFF, 3);
}

fn vwords(w: [u32; 4]) -> u128 {
    w.iter().fold(0u128, |a, &x| (a << 32) | x as u128)
}
fn vf(v: [f32; 4]) -> u128 {
    vwords(v.map(f32::to_bits))
}

#[test]
fn vmx_integer_and_float() {
    let mut t = thread();
    t.vr[1] = vwords([1, 2, 0xFFFF_FFFF, 4]);
    t.vr[2] = vwords([10, 20, 1, 40]);
    t.vr[3] = vf([1.0, 2.0, 3.0, 4.0]);
    t.vr[4] = vf([0.5, 0.5, 0.5, 0.5]);
    run(
        &mut t,
        &[
            x_form(4, 5, 1, 2, 128 >> 1) & !0x7FF | 128,                      // vadduwm v5
            (4 << 26) | (6 << 21) | (1 << 16) | (2 << 11) | 640,              // vadduws v6 (saturates)
            (4 << 26) | (7 << 21) | (3 << 16) | (4 << 11) | 10,               // vaddfp v7
            (4 << 26) | (8 << 21) | (3 << 16) | (4 << 11) | (3 << 6) | 46,    // vmaddfp v8 = v3*v3 + v4
            (4 << 26) | (9 << 21) | (1 << 16) | (2 << 11) | 140,              // vmrghw v9
            (4 << 26) | (10 << 21) | (0x1F << 16) | 908,                      // vspltisw v10, -1
            (4 << 26) | (11 << 21) | (1 << 16) | (2 << 11) | (1 << 10) | 134, // vcmpequw. v11
        ],
    );
    assert_eq!(t.vr[5], vwords([11, 22, 0, 44]));
    assert_eq!(t.vr[6], vwords([11, 22, 0xFFFF_FFFF, 44]));
    assert!(t.vscr & 1 != 0, "SAT");
    assert_eq!(t.vr[7], vf([1.5, 2.5, 3.5, 4.5]));
    assert_eq!(t.vr[8], vf([1.5, 4.5, 9.5, 16.5]));
    assert_eq!(t.vr[9], vwords([1, 10, 2, 20]));
    assert_eq!(t.vr[10], u128::MAX);
    assert_eq!(t.vr[11], 0);
    assert_eq!((t.cr >> 4) & 0xF, 2, "CR6: no element equal");
}

#[test]
fn vmx_loads_stores_and_permute() {
    let mut t = thread();
    t.gpr[3] = 0x8000;
    t.gpr[4] = 0x8013; // misaligned by 3
    t.vr[1] = 0x0011_2233_4455_6677_8899_AABB_CCDD_EEFF;
    let mut ram = FlatRam::new(0, 0x10000);
    let prog = [
        x_form(31, 1, 0, 3, 231),                                      // stvx v1, 0, r3
        x_form(31, 2, 0, 3, 103),                                      // lvx v2, 0, r3
        x_form(31, 3, 0, 4, 6),                                        // lvsl v3, 0, r4
        (4 << 26) | (4 << 21) | (2 << 16) | (2 << 11) | (3 << 6) | 43, // vperm v4 = v2 rotated by 3
        x_form(31, 5, 0, 4, 519),                                      // lvlx v5 from 0x8013
    ];
    let data: Vec<u8> = (0..16u8).collect();
    use xe_cpu::Bus;
    ram.write(0x8010, &data).unwrap();
    ram.load_words(CODE, &prog);
    t.pc = CODE;
    t.run(&mut ram, prog.len() as u64).unwrap();
    assert_eq!(t.vr[2], t.vr[1]);
    assert_eq!(t.vr[4], t.vr[1].rotate_left(24));
    let want: Vec<u8> = (3..16u8).chain([0, 0, 0]).collect();
    assert_eq!(t.vr[5].to_be_bytes().to_vec(), want);
}

#[test]
fn vmx128_forms() {
    let mut t = thread();
    // Registers above 31 need the scattered high bits.
    let vd128 = |r: u32| ((r & 31) << 21) | ((r >> 5) << 2);
    let va128 = |r: u32| ((r & 31) << 16) | (((r >> 5) & 1) << 5) | ((r >> 6) << 10);
    let vb128 = |r: u32| ((r & 31) << 11) | (r >> 5);
    t.vr[40] = vf([1.0, 2.0, 3.0, 4.0]);
    t.vr[100] = vf([2.0, 2.0, 2.0, 2.0]);
    t.vr[3] = vwords([0xA, 0xB, 0xC, 0xD]);
    t.vr[70] = vwords([1, 2, 3, 4]);
    run(
        &mut t,
        &[
            (5 << 26) | vd128(64) | va128(40) | vb128(100) | 0x090, // vmulfp128 v64
            (5 << 26) | vd128(65) | va128(40) | vb128(100) | 0x1D0, // vmsum4fp128 v65
            (6 << 26) | vd128(66) | vb128(70) | ((0xE4 & 31) << 16) | ((0xE4 >> 5) << 6) | 0x210, // vpermwi128 0xE4: reverse
            (6 << 26) | vd128(3) | vb128(70) | (0x8 << 16) | (1 << 6) | 0x710, // vrlimi128 v3, word0 <- rot1(v70)[0]
        ],
    );
    assert_eq!(t.vr[64], vf([2.0, 4.0, 6.0, 8.0]));
    assert_eq!(t.vr[65], vf([20.0; 4]));
    assert_eq!(t.vr[66], vwords([4, 3, 2, 1]));
    assert_eq!(t.vr[3], vwords([2, 0xB, 0xC, 0xD]));
}

#[test]
fn stfs_truncates() {
    let mut t = thread();
    t.fpr[1] = f(1.0 + 3.0 * 2f64.powi(-25));
    t.fpr[2] = f(2f64.powi(-140)); // a single-precision denormal
    t.gpr[3] = 0x8000;
    let ram = run(&mut t, &[xe_cpu::asm::stfs(1, 3, 0), xe_cpu::asm::stfs(2, 3, 4)]);
    assert_eq!(ram.mem[0x8000..0x8004], 0x3F80_0000u32.to_be_bytes());
    assert_eq!(ram.mem[0x8004..0x8008], 2f32.powi(-140).to_bits().to_be_bytes());
}

#[test]
fn overflow_from_finite_operands_sets_ox() {
    let mut t = thread();
    t.fpr[1] = f(f64::MAX);
    run(&mut t, &[a_form(63, 2, 1, 1, 0, 21)]);
    assert_eq!(f64::from_bits(t.fpr[2]), f64::INFINITY);
    assert_ne!(t.fpscr & (1 << 28), 0);
    let mut t = thread();
    t.fpr[1] = f(f64::INFINITY);
    run(&mut t, &[a_form(63, 2, 1, 1, 0, 21)]);
    assert_eq!(t.fpscr & (1 << 28), 0, "infinity in, infinity out is not an overflow");
}

#[test]
fn vmx128_halfword_unpack() {
    let mut t = thread();
    t.vr[2] = 0x8000_7FFF_0000_0001_1111_2222_3333_FFFF;
    let op6 = |d: u32, b: u32, xo: u32| (6 << 26) | (d << 21) | (b << 11) | xo;
    run(&mut t, &[op6(3, 2, 0x7A0), op6(4, 2, 0x7E0)]);
    assert_eq!(t.vr[3], 0xFFFF_8000_0000_7FFF_0000_0000_0000_0001);
    assert_eq!(t.vr[4], 0x0000_1111_0000_2222_0000_3333_FFFF_FFFF);
}

#[test]
fn vmx_float_edge_cases() {
    let splat = |w: u32| w as u128 * 0x0000_0001_0000_0001_0000_0001_0000_0001;
    let (pz, nz) = (splat(0), splat(0x8000_0000));
    let mut t = thread();
    t.vr[1] = pz;
    t.vr[2] = nz;
    t.vr[3] = splat(0x3F80_0000);
    t.vr[4] = splat(0x7FC0_0001);
    t.vr[5] = splat(0x7FC0_0002);
    let vx = |d: u32, a: u32, b: u32, xo: u32| (4 << 26) | (d << 21) | (a << 16) | (b << 11) | xo;
    run(
        &mut t,
        &[
            vx(10, 1, 2, 1034), // vmaxfp(+0, -0)
            vx(11, 2, 1, 1034),
            vx(12, 2, 1, 1098), // vminfp(-0, +0)
            vx(13, 1, 2, 1098),
            vx(14, 3, 4, 46 | 5 << 6), // vmaddfp: vB's NaN wins over vC's
        ],
    );
    assert_eq!((t.vr[10], t.vr[11]), (pz, pz));
    assert_eq!((t.vr[12], t.vr[13]), (nz, nz));
    assert_eq!(t.vr[14], splat(0x7FC0_0001));
}

#[test]
fn direct3d_unpack_and_pack() {
    let unpack = |d: u32, b: u32, kind: u32| 6 << 26 | d << 21 | kind << 18 | b << 11 | 0x7F0;
    let pack =
        |d: u32, b: u32, kind: u32, size: u32, shift: u32| 6 << 26 | d << 21 | (kind << 2 | size) << 16 | b << 11 | 0x610 | shift << 6;
    let mut t = thread();
    t.vr[1] = 0x0000_0000_0000_0000_7FFF_8000_80FF_0102;
    let kinds = [0, 1, 2, 3, 4];
    run(&mut t, &kinds.map(|k| unpack(10 + k, 1, k)));
    // Colour is stored ARGB and comes out RGBA.
    assert_eq!(t.vr[10], vwords([0x3F80_00FF, 0x3F80_0001, 0x3F80_0002, 0x3F80_0080]));
    assert_eq!(t.vr[11], vwords([0x403F_80FF, 0x4040_0102, 0, 0x3F80_0000]));
    assert_eq!(t.vr[12], vwords([0x4040_0102, 0x403F_FFC0, 0x4040_000F, 0x3F80_0002]));
    assert_eq!(t.vr[14], vwords([0x4040_7FFF, 0x7FC0_0000, 0x403F_80FF, 0x4040_0102]));

    // The dashboard's own encoding of a 32-bit colour into word 0.
    assert_eq!(pack(31, 12, 0, 1, 3) | 1 << 2, 0x1BE1_66D4);
    let mut t = thread();
    t.vr[1] = vwords([0x4040_0010, 0x4040_0020, 0x4100_0000, 0x3F80_0000]);
    t.vr[2] = vwords([0x3F80_0000, 0xC000_0000, 0x477F_E000, 0x7F80_0000]);
    let old = vwords([0xA, 0xB, 0xC, 0xD]);
    for n in 3..8 {
        t.vr[n] = old;
    }
    run(&mut t, &[pack(3, 1, 0, 1, 0), pack(4, 1, 0, 1, 3), pack(5, 1, 4, 2, 1), pack(6, 2, 5, 2, 0), pack(7, 2, 5, 3, 3)]);
    // Values off either end saturate: blue to 255, alpha to 0.
    assert_eq!(t.vr[3], vwords([0xA, 0xB, 0xC, 0x0010_20FF]));
    assert_eq!(t.vr[4], vwords([0x0010_20FF, 0xB, 0xC, 0xD]));
    assert_eq!(t.vr[5], vwords([0xA, 0x0010_0020, 0x7FFF_8001, 0xD]));
    assert_eq!(t.vr[6], vwords([0xA, 0xB, 0x3C00_C000, 0x7BFF_7FFF]));
    assert_eq!(t.vr[7], vwords([0xA, 0xB, 0xC, 0x3C00_C000]));
}

#[test]
fn vmx128_word_shifts_reach_every_register() {
    for a in [1u32, 33, 65, 97, 127] {
        let mut t = thread();
        t.vr[a as usize] = vwords([0x8000_0010; 4]);
        t.vr[2] = vwords([0, 4, 36, 31]);
        let op = |d: u32, xo: u32| 6 << 26 | d << 21 | (a & 31) << 16 | (a >> 5 & 1) << 5 | (a >> 6) << 10 | 2 << 11 | xo;
        run(&mut t, &[op(3, 0x050), op(4, 0x0D0), op(5, 0x150), op(6, 0x1D0)]);
        assert_eq!(t.vr[3], vwords([0x8000_0010, 0x0000_0108, 0x0000_0108, 0x4000_0008]), "vrlw128 v{a}");
        assert_eq!(t.vr[4], vwords([0x8000_0010, 0x100, 0x100, 0]), "vslw128 v{a}");
        assert_eq!(t.vr[5], vwords([0x8000_0010, 0xF800_0001, 0xF800_0001, 0xFFFF_FFFF]), "vsraw128 v{a}");
        assert_eq!(t.vr[6], vwords([0x8000_0010, 0x0800_0001, 0x0800_0001, 1]), "vsrw128 v{a}");
    }
}

#[test]
fn directed_rounding_modes() {
    let third = f(1.0 / 3.0);
    let single = |v: f32| f(v as f64);
    let step = |v: f32, up: i32| single(f32::from_bits(v.to_bits().wrapping_add_signed(up)));
    // Nearest, toward zero, up, down.
    let want = [
        [third, f(-1.0 / 3.0), single(0.1), f(1.0), f(f64::INFINITY), 0],
        [third, f(-1.0 / 3.0), step(0.1, -1), f(1.0), f(f64::MAX), 0],
        [third + 1, f(-1.0 / 3.0), single(0.1), f(1.0) + 1, f(f64::INFINITY), 1],
        [third, f(-1.0 / 3.0) + 1, step(0.1, -1), f(1.0), f(f64::MAX), 0],
    ];
    for (mode, want) in want.into_iter().enumerate() {
        let mut t = thread();
        t.fpscr = mode as u32;
        for (r, v) in [(1, 1.0), (2, 3.0), (3, -1.0), (4, 0.1), (5, 1e-30), (6, 1e300), (7, 5e-324)] {
            t.fpr[r] = f(v);
        }
        run(
            &mut t,
            &[
                a_form(63, 10, 1, 2, 0, 18), // fdiv 1/3
                a_form(63, 11, 3, 2, 0, 18), // fdiv -1/3
                x_form(63, 12, 0, 4, 12),    // frsp 0.1
                a_form(63, 13, 5, 1, 5, 29), // fmadd 1e-30 * 1e-30 + 1
                a_form(63, 14, 6, 0, 6, 25), // fmul 1e600
                a_form(63, 15, 7, 0, 5, 25), // fmul far below the smallest number
            ],
        );
        assert_eq!(t.fpr[10..16], want, "mode {mode}");
        assert_eq!(t.fpscr >> 28 & 1, 1, "overflow, mode {mode}");
        assert_eq!(t.fpscr & 3, mode as u32);
    }
}
