//! Random programs, run by the interpreter and by compiled code, must end
//! in the same state.

use xe_cpu::asm::{mfspr, mftb, mr};
use xe_cpu::{Bus, BusFault, FlatRam, Halt, Thread, TlbEntry, irq, msr, spr};
use xe_jit::{Found, Jit, Key, Mode, PAGE};
use xe_state::State;

const CODE: u64 = 0x4000;
const DATA: u64 = 0x8000;
const LEN: usize = 60;

/// Memory whose data pages do not follow each other on the host. One of
/// them has to hear of every write.
struct Ram {
    flat: FlatRam,
    heard: Vec<(u64, u8)>,
    asked: u64,
}

const WATCHED: u64 = DATA + 0x1000;

impl Ram {
    fn place(addr: u64) -> u64 {
        if (DATA..0x1_0000).contains(&addr) { addr ^ 0x7000 } else { addr }
    }
}

impl Bus for Ram {
    fn read(&mut self, addr: u64, buf: &mut [u8]) -> Result<(), BusFault> {
        self.flat.read(Ram::place(addr), buf)
    }
    fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), BusFault> {
        if addr & !0xFFF == WATCHED {
            self.heard.extend((addr..).zip(data.iter().copied()));
        }
        self.flat.write(Ram::place(addr), data)
    }
    fn ram_page(&mut self, addr: u64, write: bool, slot: usize) -> Option<(*mut u8, bool)> {
        let writable = addr & !0xFFF != WATCHED;
        let (host, _) = self.flat.ram_page(Ram::place(addr), write, slot)?;
        (writable || !write).then_some((host, writable))
    }
    fn code_addr(&self, addr: u64) -> Option<u32> {
        self.flat.code_addr(Ram::place(addr))
    }
    fn passed(&mut self) -> u64 {
        self.asked += 1;
        self.asked
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 7
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn pick<T: Copy>(&mut self, of: &[T]) -> T {
        of[self.below(of.len() as u64) as usize]
    }
    /// Values around the edges where carries, signs and shifts change.
    fn value(&mut self) -> u64 {
        match self.below(6) {
            0 => self.below(70),
            1 => (self.below(70) as i64).wrapping_neg() as u64,
            2 => (1u64 << self.below(64)).wrapping_sub(self.below(2)),
            3 => self.next() as u32 as i32 as i64 as u64,
            _ => self.next() << self.below(8),
        }
    }
    fn single(&mut self) -> u32 {
        match self.below(14) {
            // Around 3.0, where the Direct3D formats have their integers.
            12 | 13 => 0x4040_0000u32.wrapping_add_signed(self.next() as i32 >> self.pick(&[8, 13, 20, 24, 30])),
            0 => 0,
            1 => 1 << 31,
            2 => self.pick(&[f32::INFINITY, f32::NEG_INFINITY, f32::NAN, 1e-40, 3e38, -2147483648.0, 1.5e-38]).to_bits(),
            3 => self.next() as u32,
            4 => self.next() as u32 & 0x8000_FFFF,
            _ => ((self.below(2000) as f32 - 1000.0) / 8.0).to_bits(),
        }
    }
    fn vector(&mut self) -> u128 {
        match self.below(4) {
            0 => (self.next() as u128) << 70 ^ (self.next() as u128) << 30 ^ self.next() as u128,
            1 => u128::from_be_bytes(std::array::from_fn(|_| self.below(36) as u8)),
            _ => (0..4).fold(0, |a, _| a << 32 | self.single() as u128),
        }
    }
    fn double(&mut self) -> u64 {
        match self.below(11) {
            // Around the smallest denormal and normal singles.
            5 => (self.pick(&[873, 874, 875, 896, 897]) << 52) | self.next() << 63 | self.next() & 0xFFFF,
            0 => 0,
            1 => 1 << 63,
            2 => self.pick(&[f64::INFINITY, f64::NEG_INFINITY, f64::NAN, 1e-310, 3e38, 1e-40]).to_bits(),
            3 => self.next() << 8 | self.next() & 0xFF,
            4 => 0x7FF0_0000_0000_0001 | self.next() << 20,
            _ => ((self.below(2000) as f64 - 1000.0) / 8.0).to_bits(),
        }
    }
}

/// r1-r3 point at data, r4 is a small index and r5 a wild address; the rest
/// are fair game. `dense`: mostly things with neighbours of their kind, which
/// get compiled together.
fn insn(g: &mut Rng, at: usize, dense: bool) -> u32 {
    let reg = |g: &mut Rng| 6 + g.below(26) as u32;
    let any = |g: &mut Rng| g.below(32) as u32;
    let form = |op: u32, a: u32, b: u32, c: u32, xo: u32| op << 26 | a << 21 | b << 16 | c << 11 | xo;
    let rc = g.below(3) as u32 / 2;
    let base = |g: &mut Rng| if g.below(60) == 0 { 5 } else { 1 + g.below(3) as u32 };
    if g.below(4) == 0 {
        let b = base(g);
        return vector(g, b);
    }
    if g.below(40) == 0 {
        return if g.below(2) == 0 { mftb(reg(g)) } else { mfspr(reg(g), spr::TBL_RO) };
    }
    if dense && g.below(3) != 0 {
        // Few registers, so that they meet again.
        let r = 6 + g.below(6) as u32;
        let f = |g: &mut Rng| 1 + g.below(6) as u32;
        return match g.below(5) {
            0 | 1 => {
                let op = g.pick(&[32, 34, 36, 38, 40, 42, 44, 48, 48, 50, 52, 52, 52, 54, 58, 62]);
                op << 26 | r << 21 | (1 + g.below(2) as u32) << 16 | g.below(0x90) as u32 * 4
            }
            2 | 3 => {
                let xo = g.pick(&[18, 20, 21, 25, 28, 29, 30, 31]);
                g.pick(&[59, 59, 63]) << 26 | form(0, f(g), f(g), f(g), f(g) << 6 | xo << 1)
            }
            _ => match g.below(3) {
                0 => form(63, (g.below(8) as u32) << 2, f(g), f(g), 0),
                1 => form(63, f(g), 0, f(g), g.pick(&[12, 40, 72, 264, 583]) << 1),
                _ => 14 << 26 | (1 + g.below(2) as u32) << 21 | (1 + g.below(2) as u32) << 16 | g.below(64) as u32,
            },
        };
    }
    match g.below(20) {
        0..=2 => {
            // XO-form arithmetic, sometimes with OE.
            let xo = g.pick(&[266, 10, 138, 234, 202, 40, 8, 136, 232, 200, 104, 235, 233, 75, 11, 73, 9, 491, 459, 489, 457]);
            let oe = (g.below(12) == 0) as u32;
            form(31, reg(g), any(g), any(g), oe << 10 | xo << 1 | rc)
        }
        3 | 4 => {
            let xo = g.pick(&[28, 60, 124, 284, 316, 412, 444, 476, 24, 536, 27, 539, 792, 824, 794, 26, 58, 922, 954, 986]);
            form(31, any(g), reg(g), any(g), xo << 1 | rc)
        }
        5 => form(31, any(g), reg(g), any(g), 413 << 2 | (g.below(2) as u32) << 1 | rc), // sradi
        6 | 7 => {
            let op = g.pick(&[7, 8, 12, 13, 14, 15]);
            op << 26 | reg(g) << 21 | any(g) << 16 | g.below(0x1_0000) as u32
        }
        8 => {
            let op = g.pick(&[24, 25, 26, 27, 28, 29]);
            op << 26 | any(g) << 21 | reg(g) << 16 | g.below(0x1_0000) as u32
        }
        9 | 10 => {
            let op = g.pick(&[20, 21, 23, 30, 30]);
            op << 26 | any(g) << 21 | reg(g) << 16 | (g.below(0x1_0000) as u32 & if op == 30 { 0xFFF3 } else { 0xFFFF })
        }
        11 | 12 => {
            let field = (g.below(8) as u32) << 2 | g.below(2) as u32;
            match g.below(4) {
                0 => 10 << 26 | field << 21 | any(g) << 16 | g.below(0x1_0000) as u32,
                1 => 11 << 26 | field << 21 | any(g) << 16 | g.below(0x1_0000) as u32,
                2 => form(31, field, any(g), any(g), 0),
                _ => form(31, field, any(g), any(g), 32 << 1),
            }
        }
        13 => match g.below(9) {
            // Moves of a register to itself, which are hints.
            8 => g.pick(&[mr(1, 1), mr(31, 31)]) | rc,
            0 => {
                let xo = g.pick(&[257, 449, 193, 225, 33, 289, 129, 417]);
                form(19, any(g), any(g), any(g), xo << 1)
            }
            1 => form(19, (g.below(8) as u32) << 2, (g.below(8) as u32) << 2, 0, 0),
            2 => form(31, reg(g), 0, 0, 19 << 1),
            3 => form(31, any(g), 0, 0, 144 << 1) | (g.below(256) as u32) << 12,
            5 => form(31, any(g), 1, 0, 178 << 1),
            6 => form(31, reg(g), 0, 0, 83 << 1),
            4 => {
                let n = g.pick(&[1u32, 8, 9, 268, 272, 256, 26]);
                form(31, reg(g), n & 31, n >> 5, 339 << 1)
            }
            _ => {
                let n = g.pick(&[1u32, 8, 9, 272, 256]);
                form(31, any(g), n & 31, n >> 5, 467 << 1)
            }
        },
        14 | 15 => {
            let d = g.below(0x200) as u32;
            match g.below(3) {
                0 => {
                    let op = g.pick(&[32, 34, 36, 38, 40, 42, 44]);
                    op << 26 | reg(g) << 21 | base(g) << 16 | d
                }
                1 => g.pick(&[58, 62]) << 26 | reg(g) << 21 | base(g) << 16 | (d & !3),
                _ => {
                    // The update forms move the base by a few bytes.
                    let op = g.pick(&[33, 35, 37, 39, 41, 43, 45, 49, 51, 53, 55]);
                    op << 26 | reg(g) << 21 | base(g) << 16 | (g.below(17) as i32 - 8) as u16 as u32
                }
            }
        }
        16 => {
            let xo = g.pick(&[
                21, 23, 87, 279, 341, 343, 149, 151, 215, 407, 532, 534, 790, 660, 662, 918, 535, 599, 663, 727, 983, 20, 150, 84, 214,
                1014, 86, 246, 278, 598, 533,
            ]);
            form(31, reg(g), base(g), 4, xo << 1 | matches!(xo, 150 | 214) as u32)
        }
        17 => {
            let to = at as i64 + g.below(24) as i64 - 8;
            let d = ((to.clamp(0, LEN as i64) - at as i64) * 4) as u32;
            if g.below(4) == 0 {
                18 << 26 | d & 0x03FF_FFFC | g.below(2) as u32
            } else {
                let bo = g.pick(&[12, 4, 16, 18, 0, 2, 8, 10, 20]);
                16 << 26 | bo << 21 | any(g) << 16 | d & 0xFFFC | (g.below(6) == 0) as u32
            }
        }
        18 => {
            let xo = g.pick(&[18, 20, 21, 22, 23, 24, 25, 26, 28, 29, 30, 31]);
            g.pick(&[59, 63]) << 26 | form(0, any(g), any(g), any(g), any(g) << 6 | xo << 1 | (g.below(9) == 0) as u32)
        }
        _ => match g.below(5) {
            0 => form(63, (g.below(8) as u32) << 2, any(g), any(g), g.pick(&[0, 32]) << 1),
            1 => (g.pick(&[48, 50, 52, 54])) << 26 | any(g) << 21 | base(g) << 16 | g.below(0x200) as u32,
            // mtfsfi to the field with the rounding mode.
            2 if g.below(3) == 0 => form(63, 7 << 2, 0, (g.below(4) as u32) << 1, 134 << 1),
            2 => g.pick(&[2, 3]) << 26 | g.pick(&[1, 2, 4, 8, 16]) << 21 | any(g) << 16 | g.below(0x1_0000) as u32,
            _ => form(63, any(g), any(g), any(g), g.pick(&[12, 14, 15, 814, 815, 846, 40, 72, 136, 264, 583]) << 1),
        },
    }
}

fn vector(g: &mut Rng, base: u32) -> u32 {
    let any = g.next() as u32;
    match g.below(8) {
        0 | 1 => {
            let xo = g.pick(&[6, 38, 7, 39, 71, 103, 199, 231, 519, 551, 647, 679, 135, 167]);
            31 << 26 | any & 0x03E0_0000 | base << 16 | 4 << 11 | xo << 1
        }
        2 => {
            let xo = g.pick(&[0x3, 0x43, 0x83, 0xC3, 0x183, 0x1C3, 0x403, 0x443, 0x503, 0x543]);
            4 << 26 | any & 0x03E0_000C | base << 16 | 4 << 11 | xo
        }
        3 => {
            // Every VX-form operation the interpreter knows.
            let xo = g.pick(&[
                0, 64, 128, 1024, 1088, 1152, 384, 512, 768, 2, 66, 130, 258, 322, 386, 514, 578, 642, 770, 834, 898, 132, 388, 644, 900,
                452, 708, 1036, 1100, 1028, 1092, 1156, 1220, 1284, 12, 76, 140, 268, 332, 396, 524, 588, 652, 780, 844, 908, 14, 78, 10,
                74, 1034, 1098, 266, 330, 522, 586, 650, 714, 778, 842, 906, 970, 1540, 576, 640, 832, 896, 1536, 1600, 1664, 1792, 1856,
                1920, 1026, 1090, 142, 206, 270, 334, 398, 462, 526, 590, 654, 718,
            ]);
            4 << 26 | any & 0x03FF_F800 | xo
        }
        4 => {
            let xo = g.pick(&[6, 70, 134, 198, 454, 518, 582, 646, 710, 774, 838, 902, 966]);
            4 << 26 | any & 0x03FF_FC00 | xo
        }
        5 => {
            if g.below(3) == 0 {
                return 4 << 26 | any & 0x03FF_FFFF | 0x10; // vsldoi128
            }
            4 << 26 | any & 0x03FF_FFC0 | g.pick(&[42, 43, 44, 46, 47])
        }
        6 => 5 << 26 | any & 0x03FF_FFFF,
        _ => {
            let w = 6 << 26 | any & 0x03FF_FFFF;
            let xo = g.pick(&[
                0x230, 0x270, 0x2B0, 0x2F0, 0x330, 0x370, 0x3B0, 0x3F0, 0x630, 0x670, 0x730, 0x770, 0x50, 0xD0, 0x150, 0x1D0, 0x210, 0x290,
                0x710, 0x750, 0x7D0, 0, 0x40, 0x80, 0xC0, 0x100, 0x140, 0x180, 0x1C0, 0x200, 0x240, 0x280, 0x2C0, 0x300, 0x340, 0x380,
                0x3C0, 0x7F0, 0x7F0, 0x610, 0x650, 0x690, 0x6D0,
            ]);
            w & !0x7F0 | xo | if xo & 0x210 == 0x210 { 0 } else { any & 0x420 }
        }
    }
}

fn setup(seed: u64) -> (Thread, Ram) {
    let mut g = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let mut ram = FlatRam::new(0, 0x10000);
    for b in ram.mem[DATA as usize - 0x1000..].iter_mut() {
        *b = g.next() as u8;
    }
    for v in (0x100..0x1000).step_by(0x80) {
        // Handlers skip the instruction: SRR0 += 4, rfid.
        ram.load_words(v, &[0x7FFA_02A6, 0x3BFF_0004, 0x7FFA_03A6, 0x4C00_0024]);
    }
    // The same with HSRR0 and hrfid.
    ram.load_words(0x980, &[0x7FFA_4AA6, 0x3BFF_0004, 0x7FFA_4BA6, 0x4C00_0224]);
    let dense = g.below(3) == 0;
    let prog: Vec<u32> = (0..LEN).map(|at| insn(&mut g, at, dense)).chain([0x4800_0000 | (-4 * LEN as i32) as u32 & 0x03FF_FFFC]).collect();
    ram.load_words(CODE, &prog);
    let mut t = Thread::new(0);
    for r in 0..32 {
        t.gpr[r] = g.value();
        t.fpr[r] = g.double();
    }
    for r in 0..128 {
        t.vr[r] = g.vector();
    }
    for r in 1..4 {
        // Near a page boundary, so some accesses cross it.
        t.gpr[r] = DATA + 0x1000 * r as u64 - g.below(0x300);
    }
    t.gpr[4] = g.below(0x100);
    t.gpr[5] = g.next();
    t.cr = g.next() as u32;
    t.xer.ca = g.below(2) != 0;
    t.xer.so = g.below(8) == 0;
    t.ctr = g.below(5);
    t.fpscr = g.below(4) as u32 & g.below(4) as u32;
    t.lr = CODE + 4 * g.below(LEN as u64);
    t.msr |= msr::FP | msr::VMX;
    t.vscr = if g.below(16) == 0 { 0 } else { 0x1_0000 };
    if g.below(2) == 0 {
        t.tlb.push(TlbEntry::window(0, 0x1_0000, 0));
        t.msr |= msr::IR | msr::DR;
        t.msr &= !msr::HV;
    }
    if g.below(2) == 0 {
        t.msr &= !msr::SF;
    }
    if g.below(16) == 0 {
        t.msr &= !msr::FP;
    }
    if g.below(3) == 0 {
        t.irq = g.pick(&[irq::EXTERNAL, irq::DECREMENTER, irq::HDECREMENTER, irq::HDECREMENTER]);
        t.sprs[spr::LPCR as usize] |= g.below(2);
    }
    // Compiled code may take the interrupts of these a little later.
    (t.sprs[spr::DEC as usize], t.sprs[spr::HDEC as usize]) = (0x7FFF_FFFF, 0x7FFF_FFFF);
    t.pc = CODE;
    (t, Ram { flat: ram, heard: Vec::new(), asked: 0 })
}

fn run_compiled(jit: &mut Jit, t: &mut Thread, ram: &mut Ram, max: u64, budget: &mut Rng) -> Result<(), Halt> {
    let mut left = max;
    while left > 0 {
        let limit = left.min(1 + budget.below(200));
        let mut step = true;
        if let Some(at) = t.code_phys().filter(|_| !t.interrupt_due()).and_then(|pa| ram.code_addr(pa)) {
            let key = Key { ea: t.pc, at, mode: Mode::of(t) };
            let code = loop {
                if let Found::Code(c) = jit.find(t, key) {
                    break Some(c);
                }
                let page = at as usize & !0xFFF;
                let words: [u32; PAGE] =
                    std::array::from_fn(|i| u32::from_be_bytes(ram.flat.mem[page + 4 * i..page + 4 * i + 4].try_into().unwrap()));
                if jit.request(key, &words, |_| false).is_none() {
                    break None;
                }
                jit.poll(true);
            };
            if let Some(c) = code {
                let ran = jit.run(c, t, ram, limit);
                if let Some(h) = ran.halt {
                    return Err(h);
                }
                assert!(ran.insns <= limit);
                left -= ran.insns;
                step = (ran.bail || ran.insns == 0) && left > 0;
            }
        }
        if step {
            t.step(ram)?;
            left -= 1;
        }
    }
    Ok(())
}

fn state(t: &mut Thread) -> Vec<u8> {
    t.mmu_changed();
    t.insn = 0;
    t.event = None;
    t.yield_hint = false;
    let mut v = Vec::new();
    t.save(&mut v).unwrap();
    v
}

fn check(seed: u64, jit: &mut Jit) {
    let run = |steps: u64, jit: &mut Jit| {
        let (mut a, mut ram_a) = setup(seed);
        let (mut b, mut ram_b) = setup(seed);
        jit.clear();
        let x = a.run(&mut ram_a, steps).map(|_| ());
        let y = run_compiled(jit, &mut b, &mut ram_b, steps, &mut Rng(seed | 1));
        let same = format!("{x:?}") == format!("{y:?}")
            && a.icount == b.icount
            && state(&mut a) == state(&mut b)
            && ram_a.flat.mem == ram_b.flat.mem
            && ram_a.heard == ram_b.heard
            && a.reservation == b.reservation;
        (same, a, b, x, y)
    };
    const STEPS: u64 = 400;
    if run(STEPS, jit).0 {
        return;
    }
    // Find the first step after which they differ.
    let first = (1..=STEPS).find(|&n| !run(n, jit).0).unwrap_or(STEPS);
    let (_, before, ..) = run(first - 1, jit);
    let (_, a, b, x, y) = run(first, jit);
    let (_, ram) = setup(seed);
    let w = ram.flat.mem.get(before.pc as usize..before.pc as usize + 4).map_or(0, |b| u32::from_be_bytes(b.try_into().unwrap()));
    let mut diff = String::new();
    for r in 0..32 {
        if a.gpr[r] != b.gpr[r] {
            diff += &format!("r{r}: {:x} / {:x}\n", a.gpr[r], b.gpr[r]);
        }
        for r in 4 * r..4 * r + 4 {
            if a.vr[r] != b.vr[r] {
                diff += &format!("v{r}: {:032x} / {:032x}\n", a.vr[r], b.vr[r]);
            }
        }
        if a.fpr[r] != b.fpr[r] {
            diff += &format!("f{r}: {:x} / {:x}\n", a.fpr[r], b.fpr[r]);
        }
    }
    panic!(
        "seed {seed}, step {first}: {:x}: {}\ninterpreter / compiled:\n{diff}pc {:x} / {:x}, cr {:x} / {:x}, xer {:x} / {:x}, fpscr {:x} / {:x}, lr {:x} / {:x}, ctr {:x} / {:x}, icount {} / {}\n{x:?} / {y:?}\nbefore:\n{}",
        before.pc,
        xe_cpu::disasm::disasm(before.pc, w),
        a.pc,
        b.pc,
        a.cr,
        b.cr,
        a.xer.to_u64(),
        b.xer.to_u64(),
        a.fpscr,
        b.fpscr,
        a.lr,
        b.lr,
        a.ctr,
        b.ctr,
        a.icount,
        b.icount,
        before.reg_summary(),
    );
}

#[test]
fn random_programs() {
    let programs = std::env::var("XE_JIT_PROGRAMS").ok().and_then(|n| n.parse().ok()).unwrap_or(1500);
    std::thread::scope(|s| {
        for part in 0..8 {
            s.spawn(move || {
                let mut jit = Jit::new(1, None).unwrap();
                for seed in (part..programs).step_by(8) {
                    check(seed, &mut jit);
                }
            });
        }
    });
}

#[test]
fn code_is_kept_for_the_next_run() {
    let dir = std::env::temp_dir().join(format!("xe-jit-cache-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let run = || {
        let mut jit = Jit::new(1, Some(&dir)).unwrap();
        (0..200).for_each(|seed| check(seed, &mut jit));
        (jit.stats.compiled, jit.stats.kept)
    };
    // The same piece may be asked for twice in the first run.
    let (all, repeated) = run();
    assert!(repeated < all / 2);
    // Whole pages are loaded, so a few pieces end elsewhere and lead to code
    // that was not compiled before.
    let nearly_all = |(compiled, kept): (u64, u64)| assert!(kept > compiled * 97 / 100, "{kept} of {compiled}");
    nearly_all(run());

    let code = dir.join("code");
    let mut data = std::fs::read(&code).unwrap();
    let len = data.len();
    data[..len / 4].iter_mut().step_by(1000).for_each(|b| *b ^= 1);
    std::fs::write(&code, &data[..len / 2]).unwrap();
    let (compiled, kept) = run();
    assert!(kept > 0 && kept < compiled * 3 / 4);
    nearly_all(run());
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Compiles and runs what is at each of `entries`, and returns r3 for each.
fn run_each(jit: &mut Jit, prog: &[u32], entries: &[u64]) -> Vec<u64> {
    let (mut t, mut ram) = setup(1);
    for (i, w) in prog.iter().enumerate() {
        ram.flat.mem[CODE as usize + 4 * i..][..4].copy_from_slice(&w.to_be_bytes());
    }
    let run = |&at: &u64| {
        t.pc = CODE + 4 * at;
        t.gpr[3] = 0;
        run_compiled(jit, &mut t, &mut ram, prog.len() as u64 - 1 - at, &mut Rng(1)).unwrap();
        t.gpr[3]
    };
    entries.iter().map(run).collect()
}

#[test]
fn code_is_found_again_in_whatever_order_it_is_wanted() {
    let dir = std::env::temp_dir().join(format!("xe-jit-order-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let addi = |n: u32| 14 << 26 | 3 << 21 | 3 << 16 | n;
    let mut prog = vec![addi(1); 12];
    prog.push(18 << 26);
    let (up, down): (Vec<u64>, Vec<u64>) = ((0..8).collect(), (0..8).rev().collect());
    let run = |prog: &[u32], entries: &[u64]| {
        let mut jit = Jit::new(2, Some(&dir)).unwrap();
        // The cache is opened by the first piece.
        run_each(&mut jit, prog, &entries[..1]);
        jit.clear();
        let before = jit.stats;
        let r = run_each(&mut jit, prog, entries);
        (r, jit.stats.compiled - before.compiled, jit.stats.kept - before.kept)
    };
    assert_eq!(run(&prog, &up).0, [12, 11, 10, 9, 8, 7, 6, 5]);
    let (r, compiled, kept) = run(&prog, &down);
    assert_eq!(r, [5, 6, 7, 8, 9, 10, 11, 12]);
    assert_eq!((compiled, kept), (8, 8));

    // It may be wanted with floating point or vectors enabled next time.
    let mut jit = Jit::new(2, Some(&dir)).unwrap();
    run_each(&mut jit, &prog, &up);
    jit.clear();
    // What is all in the cache wakes no compiler thread, and without one no
    // job for the next run is done. Something new does.
    let new = [&[addi(9)], &prog[1..]].concat();
    run_each(&mut jit, &new, &up[..1]);
    while jit.spared() < 2 {
        std::thread::yield_now();
    }
    drop(jit);
    let mut jit = Jit::new(2, Some(&dir)).unwrap();
    run_each(&mut jit, &prog, &up[..1]);
    let words: [u32; PAGE] = std::array::from_fn(|i| prog.get(i).copied().unwrap_or(0));
    let mut t = setup(1).0;
    t.msr ^= msr::FP | msr::VMX;
    let key = Key { ea: CODE, at: CODE as u32, mode: Mode::of(&t) };
    let kept = jit.stats.kept;
    jit.request(key, &words, |_| false).unwrap();
    jit.poll(true);
    assert!(jit.stats.kept > kept);
    drop(jit);

    // Only some of what is kept is still right.
    prog[2] = addi(5);
    let (r, compiled, kept) = run(&prog, &down);
    assert_eq!(r, [5, 6, 7, 8, 9, 14, 15, 16]);
    assert!(kept > 0 && kept < compiled, "{kept} of {compiled}");

    let mut jit = Jit::new(2, Some(&dir)).unwrap();
    run_each(&mut jit, &prog, &[0]);
    jit.clear();
    let words: [u32; PAGE] = std::array::from_fn(|i| prog.get(i).copied().unwrap_or(0));
    let (mut t, mut ram) = setup(1);
    let key = Key { ea: CODE, at: CODE as u32, mode: Mode::of(&t) };
    jit.request(key, &words, |i| i == 9).unwrap();
    jit.poll(true);
    let Found::Code(c) = jit.find(&t, key) else { panic!("not compiled") };
    t.pc = CODE;
    assert!(jit.run(c, &mut t, &mut ram, 100).insns <= 9);
    std::fs::remove_dir_all(&dir).unwrap();
}
