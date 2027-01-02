//! Whole draws: microcode, vertex and texture fetches, rasterization,
//! blending and resolves. Everything has to hold in software and on the
//! graphics card; without one, only the first is tested.

use xe_gpu::fetch::{tiled_2d, tiled_3d};
use xe_gpu::host::Card;
use xe_gpu::{Graphics, Indices};

const VERTS: u32 = 0x1000;
/// 256 words of vertices, 8-in-32.
const SIZE: u32 = 256 << 2 | 2;
const TEX: u32 = 0x1_0000;
const DEST: u32 = 0x4_0000;
const TEMP: u32 = 7;

/// Two control flow instructions in three dwords.
fn cf(a: u64, b: u64) -> [u32; 3] {
    [a as u32, (a >> 32) as u32 | (b as u32) << 16, (b >> 16) as u32]
}
/// Run `count` instructions from `at` and stop; bit 2n of `fetch` marks a fetch.
fn exec_end(at: u64, count: u64, fetch: u64) -> u64 {
    2 << 44 | fetch << 16 | count << 12 | at
}
/// A vector operation on three operands with identity swizzles. `temps` has
/// a bit per operand that is a register, highest first.
fn alu(op: u32, dst: u32, mask: u32, export: bool, temps: u32, src: [u32; 3]) -> [u32; 3] {
    [50 << 26 | mask << 16 | (export as u32) << 15 | dst, 0, temps << 29 | op << 24 | src[0] << 16 | src[1] << 8 | src[2]]
}
fn mov(dst: u32, src: u32) -> [u32; 3] {
    alu(2, dst, 15, true, TEMP, [src, src, 0])
}
/// Fetch two floats from vertex constant 0.
fn vfetch2(dst: u32, stride: u32, offset: u32, swiz: u32) -> [u32; 3] {
    [1 << 19 | dst << 12, 37 << 16 | swiz, offset << 8 | stride]
}
fn tfetch(dst: u32, src: u32, slot: u32) -> [u32; 3] {
    [0b10_01_00 << 26 | slot << 20 | dst << 12 | src << 5 | 1, 0x688 | 3 << 12 | 3 << 14 | 3 << 16, 1 << 14]
}

struct Scene {
    regs: Vec<u32>,
    ram: Vec<u8>,
    r: Graphics,
    software: bool,
    /// Vertices have a depth in the place of u.
    z: bool,
    ps: Vec<u32>,
    /// Where vertices go.
    verts: u32,
}

/// Run a test with each renderer.
fn both(test: fn(&dyn Fn(u32, u32) -> Scene)) {
    test(&|w, h| Scene::new(w, h, None));
    match Card::open() {
        Ok(card) => test(&|w, h| Scene::new(w, h, Some(card.clone()))),
        Err(e) => eprintln!("only tested in software: {e}"),
    }
}

impl Scene {
    fn new(w: u32, h: u32, card: Option<Card>) -> Scene {
        let mut regs = vec![0u32; 0x8000];
        for (r, v) in [
            (0x2000, w.next_multiple_of(80)),
            (0x2082, h << 16 | w),
            (0x2104, 15),
            (0x2180, 4 << 8 | 4),
            (0x2182, 0xFFFF),
            (0x2201, 0x0001_0001),
            (0x2204, 0x9_0000),
            (0x2206, 0x300),
            (0x2307, 0),
            (0x2308, 0x100),
            (0x4800, VERTS | 3),
            (0x4801, SIZE),
        ] {
            regs[r] = v;
        }
        let software = card.is_none();
        let mut r = Graphics::default();
        if let Some(c) = card {
            r.use_card(c);
        }
        Scene { regs, ram: vec![0; 0x10_0000], r, software, z: false, ps: [cf(exec_end(1, 1, 0), 0), mov(0, 0)].concat(), verts: VERTS }
    }

    fn write(&mut self, at: u32, b: &[u8]) {
        let at = at as usize;
        self.r.memory_changed(&self.ram);
        self.r.before_write(at, b.len(), &mut self.ram);
        self.ram[at..at + b.len()].copy_from_slice(b);
    }

    fn vertices(&mut self, verts: &[[f32; 4]]) {
        for (n, v) in verts.iter().flatten().enumerate() {
            self.write(self.verts + 4 * n as u32, &v.to_be_bytes());
        }
    }

    /// Draw vertices of x, y, u, v.
    fn draw(&mut self, prim: u32, verts: &[[f32; 4]]) {
        self.vertices(verts);
        self.draw_again(prim, verts.len() as u32);
    }

    /// Draw what is in memory.
    fn draw_again(&mut self, prim: u32, count: u32) {
        // Position goes out as x, y, 0, 1 and texture coordinates as u, v, 0, 1.
        // The third float can take the place of the 0.
        let position = if self.z { [1 << 19 | 1 << 12, 57 << 16 | 0b101_010_001_000, 4] } else { vfetch2(1, 4, 0, 0b101_100_001_000) };
        let vs = [cf(exec_end(1, 4, 0b0101), 0), position, vfetch2(2, 4, 2, 0b101_100_001_000), mov(62, 1), mov(0, 2)].concat();
        self.regs[0x2208] = if self.regs[0x2208] == 6 { 6 } else { 4 };
        let code = [vs, self.ps.clone()];
        self.r.draw(&self.regs, &code, prim, Indices::Auto(count), &mut self.ram);
    }

    /// Resolve the target and read it back as dwords.
    fn resolve(&mut self, w: u32, h: u32) -> Vec<u32> {
        self.copy(w, h, 1 << 20 | 6 << 4, 6)
    }

    /// The same with a copy command and a texture format of 32 bits.
    fn copy(&mut self, w: u32, h: u32, control: u32, format: u32) -> Vec<u32> {
        self.store(w, h, control, format);
        self.r.before_read(DEST as usize, (w * h * 4) as usize, &mut self.ram);
        let at = |x, y| (DEST + tiled_2d(x, y, w, 2)) as usize;
        (0..w * h).map(|n| u32::from_le_bytes(self.ram[at(n % w, n / w)..][..4].try_into().unwrap())).collect()
    }

    /// Resolve without looking at the result.
    fn store(&mut self, w: u32, h: u32, control: u32, format: u32) {
        let set = [(0x2208, 6), (0x2318, control), (0x2319, DEST), (0x231A, h << 16 | w), (0x231B, format << 7)];
        for (r, v) in set {
            self.regs[r] = v;
        }
        let (r, b) = (w as f32 - 0.5, h as f32 - 0.5);
        self.draw(8, &[[-0.5, -0.5, 0.0, 0.0], [r, -0.5, 0.0, 0.0], [r, b, 0.0, 0.0]]);
        self.regs[0x2208] = 4;
    }

    /// A tiled 8888 texture of noise in slot 0; returns its texels.
    fn texture(&mut self, w: u32, h: u32) -> Vec<u32> {
        let mut seed = 0x1234_5678u32;
        let mut out = Vec::new();
        for n in 0..w * h {
            seed = seed.wrapping_mul(0x915F_77F5).wrapping_add(0x9E37_79B9);
            let v = seed ^ seed >> 15;
            self.write(TEX + tiled_2d(n % w, n / w, w, 2), &v.to_be_bytes());
            out.push(v);
        }
        let k = [1 << 31 | w.div_ceil(32) << 22 | 2, TEX | 2 << 6 | 6, (h - 1) << 13 | (w - 1), 0o3210 << 1 | 2 << 23, 0, 1 << 9];
        self.regs[0x4800..0x4806].copy_from_slice(&k);
        // Vertices move to the constant after the texture's.
        self.ps = [cf(exec_end(1, 2, 1), 0), tfetch(0, 0, 0), mov(0, 0)].concat();
        out
    }
}

fn quad(w: f32, h: f32) -> [[f32; 4]; 4] {
    let (l, t, r, b) = (-0.5, -0.5, w - 0.5, h - 0.5);
    [[l, t, 0.0, 0.0], [r, t, 1.0, 0.0], [l, b, 0.0, 1.0], [r, b, 1.0, 1.0]]
}

#[test]
fn a_textured_quad_comes_back_exactly() {
    both(|new| {
        for msaa in 0..3 {
            let mut s = new(64, 32);
            s.regs[0x2000] |= msaa << 16;
            let texels = s.texture(64, 32);
            // The vertex constant lives in the same slot, so give vertices slot 1.
            s.regs[0x4806] = VERTS | 3;
            s.regs[0x4807] = SIZE;
            let vs = |slot: u32, dst, off| {
                let mut w = vfetch2(dst, 4, off, 0b101_100_001_000);
                w[0] |= slot << 20;
                w
            };
            let code = [[cf(exec_end(1, 4, 0b0101), 0), vs(1, 1, 0), vs(1, 2, 2), mov(62, 1), mov(0, 2)].concat(), s.ps.clone()];
            s.vertices(&quad(64.0, 32.0));
            s.regs[0x2208] = 4;
            s.r.draw(&s.regs, &code, 6, Indices::Auto(4), &mut s.ram);
            s.regs[0x4800] = VERTS | 3;
            s.regs[0x4801] = SIZE;
            assert_eq!(s.resolve(64, 32), texels, "msaa {msaa}");
            // `edram_link.rs` recognises images by this hash: if it changes,
            // the hashes there must be recorded again or boots end in E74.
            if s.software {
                assert_eq!(*s.r.hash(), 0xFFB2_4467_5D62_CF23);
            }
        }
    });
}

#[test]
fn components_a_texture_lacks_repeat_its_last_one() {
    both(|new| {
        let cases = [
            (2, 0x4040_4040, 0x4040_4040),
            (59, 0x4040, 0x4040_4040),
            (10, 0x8040_8040, 0x8080_8040),
            (4, 0xF800_F800, 0xFFFF_0000),
            (6, 0x4433_2211, 0x4433_2211),
        ];
        for (format, texel, want) in cases {
            let mut s = new(8, 8);
            let words = if format == 59 { [texel, 0].repeat(0x200) } else { vec![texel; 0x400] };
            s.write(TEX, &words.iter().flat_map(|w: &u32| w.to_le_bytes()).collect::<Vec<u8>>());
            let k = [1 << 31 | 1 << 22 | 2, TEX | format, 7 << 13 | 7, 0o3210 << 1, 0, 1 << 9];
            s.regs[0x4806..0x480C].copy_from_slice(&k);
            s.ps = [cf(exec_end(1, 2, 1), 0), tfetch(0, 0, 1), mov(0, 0)].concat();
            s.draw(6, &quad(8.0, 8.0));
            assert_eq!(s.resolve(8, 8)[0], want, "format {format}, software {}", s.software);
        }
    });
}

/// Halo 4 keeps dim light like this and makes it brighter in the shader.
#[test]
fn compressed_channels_have_values_between_those_of_8_bits() {
    both(|new| {
        for format in [59, 49] {
            let mut s = new(8, 8);
            // From 1 to 0, with every texel four sevenths of the way up.
            let block = 1u64 | 0o4_444_444_444_444_444 << 16;
            s.write(TEX, &block.to_le_bytes().repeat(0x200));
            let k = [1 << 31 | 1 << 22 | 2, TEX | format, 7 << 13 | 7, 0o3210 << 1, 0, 1 << 9];
            s.regs[0x4806..0x480C].copy_from_slice(&k);
            s.regs[0x2001] = 7 << 16;
            s.ps = [cf(exec_end(1, 2, 1), 0), tfetch(0, 0, 1), mov(0, 0)].concat();
            s.draw(6, &quad(8.0, 8.0));
            let got = half(s.copy(8, 8, 1 << 20, 31)[0]) * 255.0;
            assert!((got - 4.0 / 7.0).abs() < 0.01, "format {format} gave {got}, software {}", s.software);
        }
    });
}

/// Call of Duty: Black Ops II keeps its glow as whole numbers, 2048 for a brightness of 1.
#[test]
fn a_copy_stores_the_kind_of_number_it_is_told_to() {
    both(|new| {
        // Fractions without and with a sign, then whole numbers without and with one.
        let cases = [(0, 0, 0x0000_FFFF), (1, 0, 0x8001_7FFF), (2, 11, 0x0000_0C00), (3, 11, 0xF400_0C00)];
        for (number, exponent, want) in cases {
            let mut s = new(8, 8);
            s.regs[0x2001] = 7 << 16;
            s.draw(6, &quad(8.0, 8.0).map(|[x, y, ..]| [x, y, 1.5, -1.5]));
            let got = s.copy(8, 8, 1 << 20, exponent << 9 | number << 6 | 25)[0];
            assert_eq!(got, want, "number {number} gave {got:#010x}, software {}", s.software);

            s.regs[0x2001] = 15 << 16;
            s.draw(6, &quad(8.0, 8.0).map(|[x, y, ..]| [x, y, f32::NAN, f32::NAN]));
            let got = s.copy(8, 8, 1 << 20, exponent << 9 | number << 6 | 25)[0];
            assert_eq!(got, 0, "number {number} gave {got:#010x} for NaN, software {}", s.software);
        }
    });
}

#[test]
fn a_raw_copy_converts_nothing_whatever_kind_of_number_it_names() {
    both(|new| {
        for number in 0..4 {
            let mut s = new(8, 8);
            s.draw(6, &quad(8.0, 8.0).map(|[x, y, ..]| [x, y, 1.0, 0.25]));
            let got = s.copy(8, 8, 0, number << 6 | 6)[0] & 0xFFFF;
            assert_eq!(got, 0x40FF, "number {number} gave {got:#06x}, software {}", s.software);
        }
    });
}

#[test]
fn draws_keep_what_memory_held_when_they_were_made() {
    both(|new| {
        let mut s = new(24, 8);
        let k = [1 << 31 | 1 << 22 | 2, TEX | 2 << 6 | 6, 7 << 13 | 7, 0o3210 << 1 | 2 << 23, 0, 1 << 9];
        s.regs[0x4806..0x480C].copy_from_slice(&k);
        s.ps = [cf(exec_end(1, 2, 1), 0), tfetch(0, 0, 1), mov(0, 0)].concat();
        let column = |n: f32| quad(8.0, 8.0).map(|[x, y, u, v]| [x + 8.0 * n, y, u, v]);
        let paint = |s: &mut Scene, color: u32| s.write(TEX, &color.to_be_bytes().repeat(0x400));
        paint(&mut s, 0x1111_1111);
        s.draw(6, &column(0.0));
        // The second draw reads new vertices, and a texture the first one
        // needs as it was.
        s.verts = VERTS + 0x2000;
        s.regs[0x4800] = s.verts | 3;
        paint(&mut s, 0x2222_2222);
        s.draw(6, &column(1.0));
        s.draw(6, &column(2.0));
        let row: Vec<u32> = s.resolve(24, 8)[..24].to_vec();
        assert_eq!(row, [[0x1111_1111; 8], [0x2222_2222; 8], [0x2222_2222; 8]].concat());
    });
}

/// Intel's driver on Linux fails once some 8000 passes are recorded and not
/// finished.
#[test]
fn the_card_may_fall_far_behind() {
    both(|new| {
        let mut s = new(8, 8);
        s.verts = VERTS + 0x2000;
        s.regs[0x4800] = s.verts | 3;
        s.store(8, 8, 1 << 20 | 6 << 4, 6);
        s.verts = VERTS;
        s.regs[0x4800] = VERTS | 3;
        s.draw(6, &quad(8.0, 8.0).map(|[x, y, ..]| [x, y, 1.0, 1.0]));
        for _ in 0..if s.software { 1 } else { 6000 } {
            s.draw_again(6, 4);
            s.regs[0x4800] = (VERTS + 0x2000) | 3;
            s.regs[0x2208] = 6;
            s.draw_again(8, 3);
            s.regs[0x4800] = VERTS | 3;
            s.regs[0x2208] = 4;
        }
        assert!(s.resolve(8, 8).iter().all(|&v| v != 0));
    });
}

#[test]
fn vertices_that_change_while_they_are_copied_are_copied_again() {
    both(|new| {
        let mut s = new(16, 8);
        if s.software {
            // It reads memory when it gets to it, and never while CPU threads
            // run.
            return;
        }
        s.r.begin_beside();
        s.draw(6, &quad(8.0, 8.0).map(|[x, y, ..]| [x, y, 1.0, 1.0]));
        // A CPU thread that still has the page, and says nothing.
        for (n, v) in quad(8.0, 8.0).map(|[x, y, ..]| [x + 8.0, y, 1.0, 1.0]).iter().flatten().enumerate() {
            s.ram[VERTS as usize + 4 * n..][..4].copy_from_slice(&v.to_be_bytes());
        }
        s.r.memory_changed(&s.ram);
        s.r.end_beside(&s.ram);
        s.draw_again(6, 4);
        assert!(s.resolve(16, 8).iter().all(|&v| v != 0));
    });
}

#[test]
fn shared_edges_are_drawn_once() {
    both(|new| {
        // A fan around an off-grid centre, added into the target: every pixel
        // must get exactly one layer.
        let mut s = new(64, 64);
        s.regs[0x2201] = 0x0101_0101;
        s.regs[0x4400] = (1.0f32 / 255.0).to_bits();
        s.ps = [cf(exec_end(1, 1, 0), 0), {
            let mut w = alu(2, 0, 15, true, 0, [0, 0, 0]);
            // Broadcast x: component c reads (swizzle + c) mod 4.
            w[1] = 0x6C << 16 | 0x6C << 8;
            w
        }]
        .concat();
        let c = [21.3, 40.7, 0.0, 0.0];
        let ring = [[-9.0, -9.0], [30.0, -9.0], [80.0, -9.0], [80.0, 33.0], [80.0, 80.0], [10.0, 80.0], [-9.0, 80.0], [-9.0, -9.0]];
        for w in ring.windows(2) {
            let p = |v: [f32; 2]| [v[0], v[1], 0.0, 0.0];
            s.draw(4, &[c, p(w[0]), p(w[1])]);
        }
        let out = s.resolve(64, 64);
        assert!(out.iter().all(|&v| v == 0x0101_0101), "{:x?}", out.iter().filter(|&&v| v != 0x0101_0101).take(4).collect::<Vec<_>>());
    });
}

#[test]
fn depth_test_keeps_the_nearer_surface() {
    both(|new| {
        // The depth clear and a constant depth come from the rectangle's z,
        // which these vertices leave at 0; compare against a cleared 1.0.
        let mut s = new(32, 32);
        let func = |f: u32| 2 | 4 | f << 4;
        s.regs[0x2002] = 100;
        s.regs[0x231D] = 0xFFFF_FF00;
        s.regs[0x2318] = 3 << 20 | 1 << 9 | 4;
        s.regs[0x2208] = 6;
        let full = [[-0.5, -0.5, 1.0, 0.0], [31.5, -0.5, 1.0, 0.0], [31.5, 31.5, 1.0, 0.0]];
        s.draw(8, &full);
        s.regs[0x2208] = 4;
        s.regs[0x2200] = func(4); // greater: 0 against 1 fails
        s.draw(8, &full);
        assert!(s.resolve(32, 32).iter().all(|&v| v == 0));
        s.regs[0x2200] = func(1); // less passes and stores 0
        s.draw(8, &full);
        assert!(s.resolve(32, 32).iter().all(|&v| v == 0xFF00_00FF));
        s.draw(8, &full.map(|v| [v[0], v[1], 0.0, 1.0])); // 0 is not less than 0
        assert!(s.resolve(32, 32).iter().all(|&v| v == 0xFF00_00FF));
    });
}

/// Samples counted so far, as the chip reports them.
fn passed(s: &mut Scene) -> u32 {
    const AT: usize = 0x8_0040;
    s.write(AT as u32, &[0xEE; 32]);
    s.r.report_passed(AT, &mut s.ram);
    s.r.before_read(AT, 32, &mut s.ram);
    let word = |n: usize| u32::from_le_bytes(s.ram[AT + 4 * n..][..4].try_into().unwrap());
    word(4).wrapping_add(word(5))
}

#[test]
fn samples_that_pass_the_depth_test_are_counted() {
    both(|new| {
        for (msaa, samples) in [(0, 1), (2, 4)] {
            let mut s = new(64, 32);
            s.regs[0x2000] |= msaa << 16;
            s.regs[0x2002] = 100;
            s.regs[0x2104] = 0;
            let start = passed(&mut s);
            s.regs[0x2200] = 2 | 7 << 4;
            s.draw(6, &quad(16.0, 8.0));
            s.draw(6, &quad(10.0, 1.0));
            let all = passed(&mut s);
            assert_eq!(all.wrapping_sub(start), (16 * 8 + 10) * samples, "msaa {msaa} software {}", s.software);
            s.regs[0x2200] = 2;
            s.draw(6, &quad(16.0, 8.0));
            assert_eq!(passed(&mut s), all, "none pass");
            // Counting goes on when the other renderer takes over.
            s.r.exact = true;
            s.regs[0x2200] = 2 | 7 << 4;
            s.draw(6, &quad(3.0, 1.0));
            s.r.exact = false;
            s.draw(6, &quad(2.0, 1.0));
            assert_eq!(passed(&mut s).wrapping_sub(all), 5 * samples);
        }
    });
}

#[test]
fn counts_arrive_on_their_own() {
    both(|new| {
        const AT: usize = 0x8_0040;
        let mut s = new(64, 32);
        s.regs[0x2002] = 100;
        s.regs[0x2200] = 2 | 7 << 4;
        s.regs[0x2104] = 0;
        // The vertices are in the page the counts go to.
        s.verts = 0x8_0800;
        s.regs[0x4800] = s.verts | 3;
        s.vertices(&quad(16.0, 8.0));
        s.ram[AT..AT + 128].fill(0xEE);
        for n in 0..3 {
            s.r.report_passed(AT + 32 * n, &mut s.ram);
            s.draw_again(6, 4);
        }
        s.verts = VERTS;
        s.regs[0x4800] = s.verts | 3;
        s.store(64, 32, 1 << 20 | 6 << 4, 6);
        s.r.before_read(AT, 4, &mut s.ram);
        let words: Vec<u32> = s.ram[AT..AT + 128].chunks(4).map(|b| u32::from_le_bytes(b.try_into().unwrap())).collect();
        let report = |passed| [0, 0, 0, 0, passed, 0, 0, 0];
        let first = words[4];
        let want = [report(first), report(first + 128), report(first + 256), [0xEEEE_EEEE; 8]].concat();
        assert_eq!(words, want, "software {}", s.software);
        if let Some(p) = s.r.pages() {
            assert!(p.pending(DEST as usize, 4), "the picture came along");
        }
    });
}

#[test]
fn reading_one_picture_leaves_the_others_on_the_card() {
    const OTHER: u32 = DEST + 0x1_0000;
    both(|new| {
        let mut s = new(64, 32);
        s.regs[0x2104] = 15;
        s.draw(6, &quad(64.0, 32.0));
        s.store(64, 32, 1 << 20 | 6 << 4, 6);
        s.regs[0x2208] = 6;
        s.regs[0x2319] = OTHER;
        s.draw(8, &[[-0.5, -0.5, 0.0, 0.0], [63.5, -0.5, 0.0, 0.0], [63.5, 31.5, 0.0, 0.0]]);
        let size = 64 * 32 * 4;
        s.r.before_read(DEST as usize, size, &mut s.ram);
        if let Some(p) = s.r.pages() {
            assert!(!p.pending(DEST as usize, size) && p.pending(OTHER as usize, size));
        }
        s.r.before_read(OTHER as usize, size, &mut s.ram);
        let at = |at: u32| s.ram[at as usize..][..size].to_vec();
        assert!(at(DEST).iter().any(|&b| b != 0));
        assert!(at(DEST) == at(OTHER), "software {}", s.software);
    });
}

#[test]
fn what_was_read_before_comes_back_on_its_own() {
    const PAGE: usize = 0x1000;
    both(|new| {
        let mut s = new(64, 32);
        let at = DEST as usize;
        let picture = |s: &mut Scene, u: f32| {
            s.draw(6, &quad(64.0, 32.0).map(|[x, y, ..]| [x, y, u, 0.0]));
            s.store(64, 32, 1 << 20 | 6 << 4, 6);
        };
        let first = |s: &mut Scene| {
            s.r.before_read(at, 4, &mut s.ram);
            assert!(s.ram[at..at + PAGE].chunks(4).all(|b| b == &s.ram[at..at + 4]), "software {}", s.software);
            s.ram[at..at + 4].to_vec()
        };
        picture(&mut s, 0.25);
        let quarter = first(&mut s);
        picture(&mut s, 1.0);
        let one = first(&mut s);
        assert_ne!(quarter, one);
        if let Some(p) = s.r.pages() {
            assert!(!p.pending(at, PAGE) && p.pending(at + PAGE, PAGE), "the rest came along");
        }
        s.r.before_read(at + PAGE, 4, &mut s.ram);
        assert_eq!(s.ram[at + PAGE..][..4], one);

        for _ in 0..20 {
            picture(&mut s, 1.0);
        }
        picture(&mut s, 0.25);
        assert_eq!(first(&mut s), quarter);

        picture(&mut s, 1.0);
        s.write(DEST, &[0xEE; 4]);
        s.r.before_read(at, PAGE, &mut s.ram);
        assert_eq!(s.ram[at..at + 8], [&[0xEE; 4], &one[..]].concat());
        picture(&mut s, 0.25);
        assert_eq!(first(&mut s), quarter);
    });
}

#[test]
fn a_surface_drawn_again_has_the_same_depth() {
    both(|new| {
        for float in 0..2 {
            let mut s = new(80, 32);
            s.z = true;
            s.regs[0x2002] = 0x100 | float << 16;
            let slope = quad(80.0, 32.0).map(|[x, y, ..]| [x, y, 0.3 + x / 173.0 + y / 311.0, 1.0]);
            s.regs[0x2104] = 0;
            s.regs[0x2200] = 7 << 4 | 6;
            s.draw(6, &slope);
            // Set the stencil by drawing colour over it, as Halo: Reach does.
            s.regs[0x2001] = 0x100;
            s.regs[0x2104] = 1;
            s.regs[0x2200] = 0;
            s.draw(6, &quad(80.0, 32.0).map(|[x, y, ..]| [x, y, 0.0, 1.0]));
            // It is part of a surface with the other kind of depth for a while.
            s.regs[0x2002] = 0x100 | (1 - float) << 16;
            s.regs[0x2104] = 0;
            s.regs[0x2200] = 2;
            s.draw(6, &slope);
            s.regs[0x2002] = 0x100 | float << 16;
            s.regs[0x2001] = 0;
            s.regs[0x2104] = 15;
            s.regs[0x2200] = 6 << 4 | 2;
            s.draw(6, &slope);
            let lost = s.resolve(80, 32).iter().filter(|&&v| v == 0).count();
            assert_eq!(lost, 0, "float {float}, software {}", s.software);
        }
    });
}

#[test]
fn a_cleared_surface_has_no_depth_from_before() {
    both(|new| {
        let mut s = new(80, 32);
        s.z = true;
        s.regs[0x2002] = 0x100 | 1 << 16;
        s.regs[0x2104] = 0;
        s.regs[0x2200] = 7 << 4 | 6;
        // This is 1 in 24 bits.
        s.draw(6, &quad(80.0, 32.0).map(|[x, y, ..]| [x, y, 0.999_999_9, 1.0]));
        s.regs[0x231D] = 0xF000_0000;
        s.store(80, 32, 1 << 20 | 1 << 9 | 4, 22);
        s.regs[0x2104] = 15;
        s.regs[0x2200] = 2 << 4 | 2;
        s.draw(6, &quad(80.0, 32.0).map(|[x, y, ..]| [x, y, 1.0, 1.0]));
        let lost = s.resolve(80, 32).iter().filter(|&&v| v == 0).count();
        assert_eq!(lost, 0, "software {}", s.software);
    });
}

#[test]
fn depth_that_is_put_back_after_a_clear_is_the_same() {
    both(|new| {
        for float in 0..2 {
            let mut s = new(80, 32);
            s.z = true;
            s.regs[0x2002] = 0x100 | float << 16;
            let slope = quad(80.0, 32.0).map(|[x, y, ..]| [x, y, 0.3 + x / 173.0 + y / 311.0, 1.0]);
            s.regs[0x2104] = 0;
            s.regs[0x2200] = 7 << 4 | 6;
            s.draw(6, &slope);
            // Halo 4 copies depth to memory with a clear, uses the place for
            // something else, and draws the copy back as colour.
            s.store(80, 32, 1 << 20 | 1 << 9 | 4, 22);
            let k = [1 << 31 | 3 << 22 | 2, DEST | 6, 31 << 13 | 79, 0o3210 << 1 | 2 << 23, 0, 1 << 9];
            s.regs[0x4806..0x480C].copy_from_slice(&k);
            let plain = std::mem::replace(&mut s.ps, [cf(exec_end(1, 2, 1), 0), tfetch(0, 0, 1), mov(0, 0)].concat());
            s.z = false;
            s.regs[0x2001] = 0x100;
            s.regs[0x2104] = 15;
            s.regs[0x2200] = 0;
            // The halves of a tile are the other way around in depth.
            s.draw(6, &quad(80.0, 32.0).map(|[x, y, u, v]| [x, y, u + 0.5, v]));
            s.ps = plain;
            s.z = true;
            s.regs[0x2001] = 0;
            s.regs[0x2200] = 6 << 4 | 2;
            s.draw(6, &slope);
            let lost = s.resolve(80, 32).iter().filter(|&&v| v == 0).count();
            assert_eq!(lost, 0, "float {float}, software {}", s.software);
        }
    });
}

#[test]
fn depth_that_was_somewhere_else_in_between_is_the_same() {
    both(|new| {
        for (test, side) in [(6, 1.0), (3, -1.0)] {
            let mut s = new(80, 32);
            s.z = true;
            s.regs[0x2002] = 0x100 | 1 << 16;
            let slope = |far: f32| quad(80.0, 32.0).map(|[x, y, ..]| [x, y, 0.3 + x / 173.0 + y / 311.0 - far, 1.0]);
            s.regs[0x2104] = 0;
            s.regs[0x2200] = 7 << 4 | 6;
            s.draw(6, &slope(0.0));
            s.store(80, 32, 1 << 20 | 1 << 9 | 4, 22);
            // Halo 4 draws the last rows of a picture where the first ones
            // were, before it puts the depth of all of them back.
            s.draw(6, &slope(0.2));
            let k = [1 << 31 | 3 << 22 | 2, DEST | 6, 31 << 13 | 79, 0o3210 << 1 | 2 << 23, 0, 1 << 9];
            s.regs[0x4806..0x480C].copy_from_slice(&k);
            let plain = std::mem::replace(&mut s.ps, [cf(exec_end(1, 2, 1), 0), tfetch(0, 0, 1), mov(0, 0)].concat());
            s.z = false;
            s.regs[0x2001] = 0x100;
            s.regs[0x2104] = 15;
            s.regs[0x2200] = 0;
            s.draw(6, &quad(80.0, 32.0).map(|[x, y, u, v]| [x, y, u + 0.5, v]));
            s.ps = plain;
            s.z = true;
            s.regs[0x2001] = 0;
            s.regs[0x2200] = test << 4 | 2;
            // A little behind it, then in the same place.
            s.draw(6, &slope(side * 1e-4));
            let shown = s.resolve(80, 32).iter().filter(|&&v| v != 0).count();
            assert_eq!(shown, 0, "test {test}, software {}", s.software);
            s.draw(6, &slope(0.0));
            let lost = s.resolve(80, 32).iter().filter(|&&v| v == 0).count();
            assert_eq!(lost, 0, "test {test}, software {}", s.software);
        }
    });
}

#[test]
fn draws_that_compare_depth_either_way_find_the_same_surface() {
    both(|new| {
        for cleared in [false, true] {
            let mut s = new(80, 32);
            s.z = true;
            s.regs[0x2002] = 0x100 | 1 << 16;
            s.regs[0x2104] = 0;
            if cleared {
                // 0.75 where depth was 0 so far.
                s.regs[0x231D] = 0xE8_0000 << 8;
                s.store(80, 32, 1 << 20 | 1 << 9 | 4, 22);
            } else {
                s.z = false;
                s.regs[0x2001] = 0x100;
                s.regs[0x2104] = 15;
                s.regs[0x2200] = 0;
                s.ps = [cf(exec_end(1, 1, 0), 0), alu(2, 0, 15, true, 0, [0, 0, 0])].concat();
                s.regs[0x4400..0x4404].copy_from_slice(&[0f32, 0.0, 0.0, 232.0 / 255.0].map(f32::to_bits));
                s.draw(6, &quad(80.0, 32.0));
                s.ps = [cf(exec_end(1, 1, 0), 0), mov(0, 0)].concat();
                s.z = true;
                s.regs[0x2001] = 0;
            }
            for (n, test) in [6, 3, 6, 3].into_iter().enumerate() {
                s.regs[0x2104] = 0;
                s.regs[0x2200] = test << 4 | 2;
                let before = passed(&mut s);
                s.draw(6, &quad(80.0, 32.0).map(|[x, y, ..]| [x, y, 0.75, 1.0]));
                let count = passed(&mut s) - before;
                assert_eq!(count, 80 * 32, "draw {n}, cleared {cleared}, software {}", s.software);
            }
        }
    });
}

#[test]
fn a_copy_to_an_unknown_format_still_clears() {
    both(|new| {
        let mut s = new(32, 32);
        s.draw(6, &quad(32.0, 32.0).map(|[x, y, ..]| [x, y, 1.0, 1.0]));
        s.regs[0x231E] = 0x1234_5678;
        s.store(32, 32, 1 << 20 | 1 << 8 | 6 << 4, 63);
        assert!(s.resolve(32, 32).iter().all(|&v| v == 0x1234_5678), "software {}", s.software);
    });
}

/// Halo 3: ODST does this.
#[test]
fn a_draw_may_have_the_same_surface_twice() {
    const REPLACE: u32 = 0x0001_0001;
    const ADD: u32 = 0x0101_0101;
    both(|new| {
        for (mask, blend, want) in [(0xFF, REPLACE, 0x8844_2211), (0x3F, REPLACE, 0x4433_2211), (0xFF, ADD, 0xCC77_4422)] {
            let mut s = new(32, 32);
            s.regs[0x2104] = mask;
            s.regs[0x2209] = blend;
            for (n, v) in [0x11, 0x22, 0x33, 0x44, 0x11, 0x22, 0x44, 0x88].into_iter().enumerate() {
                s.regs[0x4400 + n] = (v as f32 / 255.0).to_bits();
            }
            s.ps = [cf(exec_end(1, 2, 0), 0), alu(2, 0, 15, true, 0, [0; 3]), alu(2, 1, 15, true, 0, [1, 1, 0])].concat();
            s.draw(6, &quad(32.0, 32.0));
            let got = s.resolve(32, 32);
            assert!(got.iter().all(|&v| v == want), "mask {mask:x} blend {blend:x}: {:08x}, software {}", got[0], s.software);
        }
    });
}

#[test]
fn the_card_adds_two_colors_of_a_draw_to_the_same_surface() {
    both(|new| {
        let mut s = new(32, 32);
        s.regs[0x2104] = 0xFF;
        s.regs[0x2201] = 0x0101_0101;
        s.regs[0x2209] = 0x0101_0101;
        // A colour below 0 takes nothing away from the other one.
        for (n, v) in [0x11, 0x22, -0x33, 0x44, 0x11, 0x22, 0x33, 0x88].into_iter().enumerate() {
            s.regs[0x4400 + n] = (v as f32 / 255.0).to_bits();
        }
        s.ps = [cf(exec_end(1, 2, 0), 0), alu(2, 0, 15, true, 0, [0; 3]), alu(2, 1, 15, true, 0, [1, 1, 0])].concat();
        for _ in 0..2 {
            s.draw(6, &quad(32.0, 32.0));
        }
        let got = s.resolve(32, 32);
        assert!(got.iter().all(|&v| v == 0xFF66_8844), "{:08x}, software {}", got[0], s.software);
        assert_eq!(s.r.notes().collect::<Vec<_>>(), [""; 0]);
    });
}

#[test]
fn a_draw_without_a_surface_pitch_changes_nothing() {
    both(|new| {
        let mut s = new(32, 32);
        let pitch = std::mem::take(&mut s.regs[0x2000]);
        s.regs[0x2002] = 0x400;
        s.regs[0x2200] = 7 << 4 | 6;
        s.draw(6, &quad(32.0, 32.0).map(|[x, y, ..]| [x, y, 1.0, 1.0]));
        s.regs[0x2000] = pitch;
        assert!(s.resolve(32, 32).iter().all(|&v| v == 0), "software {}", s.software);
    });
}

#[test]
fn polygon_offset_moves_depth() {
    both(|new| {
        // A surface that recedes by 1/128 a pixel, then a second one a little
        // behind it that shows only when its offset brings it to the front.
        let shown = |float: u32, prim: u32, flip: bool, mode: u32, front: [f32; 2], back: [f32; 2], behind: f32| {
            let mut s = new(64, 32);
            s.z = true;
            s.regs[0x2002] = 0x100 | float << 16;
            let quad = |z: f32| {
                let mut q = quad(64.0, 32.0).map(|[x, y, ..]| [x, y, (x + 0.5) / 128.0 + 0.25 + z, 1.0]);
                if flip {
                    q.swap(1, 2);
                }
                q
            };
            let count = if prim == 8 { 3 } else { 4 };
            s.regs[0x2104] = 0;
            s.regs[0x2200] = 7 << 4 | 6;
            s.draw(6, &quad(0.0));
            s.regs[0x2104] = 15;
            s.regs[0x2200] = 1 << 4 | 2;
            s.regs[0x2205] = 1 << 2 | mode;
            for (n, v) in front.into_iter().chain(back).enumerate() {
                s.regs[0x2380 + n] = v.to_bits();
            }
            s.draw(prim, &quad(behind)[..count]);
            s.regs[0x2205] = 0;
            let out = s.resolve(64, 32);
            assert!(out.iter().all(|v| (*v == 0) == (out[0] == 0)), "in parts");
            out[0] != 0
        };
        let (front, back, others) = (1 << 11, 1 << 12, 1 << 13);
        let none = [0.0; 2];
        for float in 0..2 {
            // The constant is a depth, whatever the format.
            let near = [0.0, -0.011];
            assert!(shown(float, 6, false, front, near, none, 0.01));
            assert!(!shown(float, 6, false, front, near, none, 0.012));
            assert!(!shown(float, 6, false, back | others, near, none, 0.01));
            // The scale is in sixteenths of the slope.
            let near = [-32.0, 0.0];
            assert!(shown(float, 6, false, front, near, none, 0.015));
            assert!(!shown(float, 6, false, front, near, none, 0.017));
            // Each face has its own.
            let near = [0.0, -0.011];
            assert!(shown(float, 6, true, front | back, none, near, 0.01));
            assert!(!shown(float, 6, true, front | back, near, none, 0.01));
            assert!(!shown(float, 6, true, front, near, near, 0.01));
            // Shapes that are not polygons have a switch, and use the front's.
            assert!(shown(float, 8, false, others, near, none, 0.01));
            assert!(!shown(float, 8, false, front | back, near, near, 0.01));
            let near = [-32.0, 0.0];
            assert!(shown(float, 8, false, others, near, none, 0.015));
            assert!(!shown(float, 8, false, others, near, none, 0.017));
        }
    });
}

#[test]
fn polygon_offset_follows_a_slope_that_begins_behind_the_eye() {
    both(|new| {
        // A floor whose depth changes by 1/80 a pixel, then a second one a
        // little behind it with an offset of -1 slope.
        let shown = |float: u32, behind: f32| {
            let mut s = new(32, 32);
            s.regs[0x2002] = 0x100 | float << 16;
            let floor = |s: &mut Scene, behind: f32| {
                let corner = |x: f32, w: f32| [x, -0.5, (0.9 + behind) * w - 0.1, w];
                s.vertices(&[corner(-8.0, -1.0), corner(8.0, -1.0), corner(-8.0, 4.0), corner(8.0, 4.0)]);
                let position = [1 << 19 | 1 << 12, 38 << 16 | 0b011_010_001_000, 4];
                let vs = [cf(exec_end(1, 3, 0b01), 0), position, mov(62, 1), mov(0, 1)].concat();
                s.r.draw(&s.regs, &[vs, s.ps.clone()], 6, Indices::Auto(4), &mut s.ram);
            };
            s.regs[0x2208] = 4;
            clip_space(&mut s);
            s.regs[0x2104] = 0;
            s.regs[0x2200] = 7 << 4 | 6;
            floor(&mut s, 0.0);
            s.regs[0x2104] = 15;
            s.regs[0x2200] = 1 << 4 | 2;
            s.regs[0x2205] = 1 << 11 | 1 << 12;
            for n in [0, 2] {
                s.regs[0x2380 + n] = (-16.0f32).to_bits();
            }
            floor(&mut s, behind);
            s.regs[0x2205] = 0;
            s.regs[0x2204] = 0x9_0000;
            s.regs[0x2206] = 0x300;
            s.resolve(32, 32)[19 * 32..].iter().filter(|&&v| v != 0).count()
        };
        for float in 0..2 {
            assert_eq!(shown(float, 0.0115), 13 * 32);
            assert_eq!(shown(float, 0.0135), 0);
        }
    });
}

#[test]
fn an_offset_that_changes_with_every_draw_needs_one_pipeline() {
    let Ok(card) = Card::open() else {
        eprintln!("skipped: no graphics card");
        return;
    };
    let mut s = Scene::new(64, 32, Some(card.clone()));
    s.regs[0x2205] = 1 << 11 | 1 << 12;
    s.regs[0x2200] = 7 << 4 | 6;
    let built: Vec<u64> = (1..10)
        .map(|n| {
            for face in [0, 2] {
                s.regs[0x2380 + face] = (n as f32 / 7.0).to_bits();
            }
            s.draw(6, &quad(64.0, 32.0));
            s.resolve(64, 32);
            card.timings.pipelines.load(std::sync::atomic::Ordering::Relaxed)
        })
        .collect();
    assert_eq!(built, [1; 9]);
}

#[test]
fn window_offset_moves_scissor_and_vertices() {
    both(|new| {
        let mut s = new(32, 32);
        s.regs[0x2205] = 1 << 16;
        s.regs[0x2080] = ((-16i32 as u32) & 0x7FFF) << 16;
        s.regs[0x2081] = 16 << 16;
        s.regs[0x2082] = 24 << 16 | 32;
        s.draw(8, &[[-0.5, -0.5, 1.0, 0.0], [31.5, -0.5, 1.0, 0.0], [31.5, 31.5, 1.0, 0.0]]);
        s.regs[0x2205] = 0;
        s.regs[0x2080] = 0;
        s.regs[0x2081] = 0;
        s.regs[0x2082] = 32 << 16 | 32;
        let out = s.resolve(32, 32);
        for (n, v) in out.iter().enumerate() {
            assert_eq!(*v != 0, n / 32 < 8, "row {}", n / 32);
        }
    });
}

#[test]
fn loops_predicates_and_relative_constants() {
    both(|new| {
        // r1.x = sum of c[aL].x over a loop, then a predicated export picks
        // red when u is zero and green otherwise.
        let start = 7u64 << 44 | 3;
        let end = 8u64 << 44 | 1;
        let body = 1u64 << 44 | 1 << 12 | 4;
        let last = 2u64 << 44 | 4 << 12 | 5;
        let mut sum = alu(0, 1, 15, false, 0b110, [1, 0, 0]);
        sum = [sum[0], sum[1] | 1 << 31, 0b101 << 29 | 1 << 16];
        // The second operand is constant 0 + aL.
        let mut pred = alu(2, 3, 0, false, TEMP, [0, 0, 0]);
        // Predicate on r0.x being zero.
        pred = [27 << 26 | 1 << 20 | 3 << 8, 1 << 6, pred[2]];
        let on = |w: [u32; 3], p: u32| [w[0], w[1] | 1 << 28 | p << 27, w[2]];
        let ps = [cf(start, body), cf(end, last), [0; 3], [0; 3], sum, pred, on(mov(0, 1), 1), on(mov(0, 0), 0), mov(1, 1)].concat();
        let mut s = new(32, 32);
        s.ps = ps;
        s.regs[0x4908] = 4 | 2 << 16; // four times, aL = 0, 2, 4, 6
        for n in 0..8 {
            s.regs[0x4400 + 4 * n] = (n as f32 / 30.0).to_bits();
        }
        let strip = |u: f32, x: f32| [[x - 0.5, -0.5, u, 1.0], [x + 15.5, -0.5, u, 1.0], [x + 15.5, 31.5, u, 1.0]];
        s.draw(8, &strip(0.0, 0.0));
        s.draw(8, &strip(0.25, 16.0));
        let out = s.resolve(32, 32);
        // 0 + 2 + 4 + 6 = 12 of 30. Elsewhere the coordinates show.
        assert_eq!(out[0] & 0xFF, 102);
        assert_eq!(out[31], 0xFF00_FF40);
    });
}

#[test]
fn pixels_that_jump_apart_meet_again() {
    both(|new| {
        // Four times, r1 += c0 where u is zero and c1 elsewhere. Then a
        // subroutine adds c2.
        let exec = |at: u64| 1 << 44 | 1 << 12 | at;
        let jump = 11u64 << 44;
        let flow = [
            cf(exec(6), 7 << 44 | 8),
            cf(exec(7), jump | 1 << 14 | 6),
            cf(exec(8), jump | 1 << 13 | 7),
            cf(exec(9), 8 << 44 | 2),
            cf(9 << 44 | 1 << 13 | 10, exec_end(11, 1, 0)),
            cf(exec(10), 10 << 44),
        ];
        let zero = alu(1, 1, 15, false, 0b100, [0, 3, 0]);
        let pred = [27 << 26 | 1 << 20 | 3 << 8, 1 << 6, TEMP << 29];
        let add = |c| alu(0, 1, 15, false, 0b101, [1, c, 0]);
        let mut s = new(32, 32);
        s.ps = [&flow[..], &[zero, pred, add(0), add(1), add(2), mov(0, 1)]].concat().concat();
        s.regs[0x4908] = 4;
        for (n, c) in [[0.1, 0.0, 0.0, 0.0], [0.0, 0.1, 0.0, 0.0], [0.0, 0.0, 0.2, 1.0f32]].into_iter().enumerate() {
            s.regs[0x4400 + 4 * n..][..4].copy_from_slice(&c.map(f32::to_bits));
        }
        let strip = |u: f32, x: f32| [[x - 0.5, -0.5, u, 1.0], [x + 14.5, -0.5, u, 1.0], [x + 14.5, 31.5, u, 1.0]];
        s.draw(8, &strip(0.0, 0.0));
        s.draw(8, &strip(0.25, 15.0));
        let out = s.resolve(32, 32);
        assert_eq!([out[0], out[14], out[15], out[29]], [0xFF33_0066, 0xFF33_0066, 0xFF33_6600, 0xFF33_6600], "software {}", s.software);
    });
}

#[test]
fn negating_a_constant_with_register_operation_negates_both() {
    both(|new| {
        // -c1.x - -r0.x, with c1.x = 0.2 and r0.x = 0.6, into every channel.
        let mut s = new(32, 32);
        s.regs[0x4404] = 0.2f32.to_bits();
        // Constant component w + 3 (x), register component 0; register 0.
        let sub = [46 << 26 | 15 << 20 | 1 << 8, 1 << 24 | 1 << 6, 1];
        s.ps = [cf(exec_end(1, 2, 0), 0), sub, mov(0, 1)].concat();
        let full = [[-0.5, -0.5, 0.6, 0.0], [31.5, -0.5, 0.6, 0.0], [31.5, 31.5, 0.6, 0.0]];
        s.draw(8, &full);
        assert!(s.resolve(32, 32).iter().all(|&v| v == 0x6666_6666));
    });
}

/// Positions are clip space, over a 32x32 viewport.
fn clip_space(s: &mut Scene) {
    s.regs[0x2204] = 1 << 19 | s.regs[0x2204] & 63;
    s.regs[0x2206] = 0x43F;
    for (n, v) in [16.0f32, 16.0, -16.0, 16.0, 1.0, 0.0].into_iter().enumerate() {
        s.regs[0x210F + n] = v.to_bits();
    }
}

#[test]
fn user_clip_planes_cut_triangles() {
    both(|new| {
        let mut s = new(32, 32);
        // Plane 1 keeps x >= -0.5 and plane 3 y <= 0.25, in clip space.
        s.regs[0x2204] = 1 << 1 | 1 << 3;
        clip_space(&mut s);
        for (at, v) in [(4, 1.0f32), (7, 0.5), (13, -1.0), (15, 0.25)] {
            s.regs[0x2388 + at] = v.to_bits();
        }
        s.draw(5, &[[-1.0, 1.0, 1.0, 1.0], [1.0, 1.0, 1.0, 1.0], [1.0, -1.0, 1.0, 1.0], [-1.0, -1.0, 1.0, 1.0]]);
        s.regs[0x2204] = 0x9_0000;
        s.regs[0x2206] = 0x300;
        for (n, v) in s.resolve(32, 32).into_iter().enumerate() {
            let (x, y) = (n % 32, n / 32);
            assert_eq!(v != 0, x >= 8 && y >= 12, "pixel {x}, {y}");
        }
    });
}

#[test]
fn a_line_is_one_pixel_wide_and_ends_at_the_edge_of_clip_space() {
    both(|new| {
        let mut s = new(32, 32);
        clip_space(&mut s);
        // Along the middle of row 8, from the left half to far past the right
        // edge.
        let y = 1.0 - 8.5 / 16.0;
        s.draw(2, &[[-0.5, y, 1.0, 1.0], [5.0, y, 1.0, 1.0]]);
        s.regs[0x2204] = 0x9_0000;
        s.regs[0x2206] = 0x300;
        for (n, v) in s.resolve(32, 32).into_iter().enumerate() {
            let (x, y) = (n % 32, n / 32);
            assert_eq!(v != 0, x >= 8 && y == 8, "pixel {x}, {y}, software {}", s.software);
        }
    });
}

#[test]
fn a_rectangle_covers_its_pixels_whichever_corners_it_is_given_by() {
    both(|new| {
        for (msaa, part) in [(0, 0.0), (0, 0.4), (0, -0.4), (1, 0.0), (2, 0.0)] {
            for turn in 0..4 {
                // The scissor stays open far below it, and it crosses a tile.
                let mut s = new(160, 96);
                s.regs[0x2000] |= msaa << 16;
                let (x0, y0, x1, y1) = (77, 13, 99, 51);
                let at = |x: i32, y: i32| [x as f32 - 0.5 + part, y as f32 - 0.5 - part, 1.0, 1.0];
                let corners = [at(x0, y0), at(x1, y0), at(x1, y1), at(x0, y1)];
                s.draw(8, &[0, 1, 2].map(|n| corners[(turn + n) % 4]));
                for (n, v) in s.resolve(160, 96).into_iter().enumerate() {
                    let (x, y) = (n as i32 % 160, n as i32 / 160);
                    let inside = (x0..x1).contains(&x) && (y0..y1).contains(&y);
                    assert_eq!(v != 0, inside, "pixel {x}, {y}, msaa {msaa}, {part}, turn {turn}, software {}", s.software);
                }
            }
        }
    });
}

#[test]
fn a_rectangle_with_w_zero_covers_everything() {
    both(|new| {
        let mut s = new(32, 32);
        clip_space(&mut s);
        s.vertices(&[[-1.0, 1.0, 1.0, 1.0], [1.0, 1.0, 1.0, 1.0], [-1.0, -1.0, 1.0, 1.0]]);
        // Position is x, y, 0, 0.
        let vs = [cf(exec_end(1, 4, 0b0101), 0), vfetch2(1, 4, 0, 0b100_100_001_000), vfetch2(2, 4, 2, 0b101_100_001_000)];
        let vs = [&vs[..], &[mov(62, 1), mov(0, 2)]].concat().concat();
        s.regs[0x2208] = 4;
        s.r.draw(&s.regs, &[vs, s.ps.clone()], 8, Indices::Auto(3), &mut s.ram);
        s.regs[0x2204] = 0x9_0000;
        s.regs[0x2206] = 0x300;
        let bare = s.resolve(32, 32).iter().filter(|&&v| v == 0).count();
        assert_eq!(bare, 0, "software {}", s.software);
    });
}

#[test]
fn a_mini_fetch_reads_the_vertex_of_the_full_fetch_before_it() {
    both(|new| {
        let mut s = new(32, 32);
        s.vertices(&quad(32.0, 32.0).map(|[x, y, ..]| [x, y, 1.0, 1.0]));
        // The full fetch writes over the register its index came from.
        let mut position = vfetch2(1, 0, 0, 0b101_100_001_000);
        position[1] |= 1 << 30;
        let vs = [cf(exec_end(1, 4, 0b0101), 0), vfetch2(0, 4, 2, 0b101_100_001_000), position, mov(62, 1), mov(0, 0)].concat();
        s.regs[0x2208] = 4;
        s.r.draw(&s.regs, &[vs, s.ps.clone()], 6, Indices::Auto(4), &mut s.ram);
        let bare = s.resolve(32, 32).iter().filter(|&&v| v == 0).count();
        assert_eq!(bare, 0, "software {}", s.software);
    });
}

const STREAM: u32 = 0x8_0000;

/// Draw a point for each of `values`, with a shader that writes it to memory
/// as element n of a stream and nothing else.
fn export(s: &mut Scene, values: &[[f32; 4]], room: u32, format: u32, number: u32, endian: u32) {
    s.vertices(values);
    export_again(s, values.len() as u32, room, format, number, endian);
}

fn export_again(s: &mut Scene, count: u32, room: u32, format: u32, number: u32, endian: u32) {
    export_to(s, STREAM, count, room, format, number, endian);
}

fn export_to(s: &mut Scene, at: u32, count: u32, room: u32, format: u32, number: u32, endian: u32) {
    let stream = [1 << 30 | at >> 2, 0x4B00_0000, 0x4B0 << 20 | number << 16 | format << 8 | endian, 0x4B00_0000 | room];
    s.regs[0x4000..0x4004].copy_from_slice(&stream);
    s.regs[0x4004..0x4008].copy_from_slice(&[0f32, 1.0, 0.0, 0.0].map(f32::to_bits));
    // Address 32 is constant 0 with the number of the vertex added to y.
    let mut address = alu(11, 32, 15, true, 0b100, [0, 1, 0]);
    address[1] = 0b01_10_11_00 << 16;
    let position = alu(2, 62, 15, true, 0, [1, 1, 0]);
    let vs = [
        cf(12 << 44 | 3 << 41, exec_end(2, 5, 0b0101)),
        cf(0, 0),
        vfetch2(1, 4, 0, 0b111_111_001_000),
        vfetch2(1, 4, 2, 0b001_000_111_111),
        address,
        mov(33, 1),
        position,
    ];
    let (mask, mode) = (std::mem::take(&mut s.regs[0x2104]), std::mem::replace(&mut s.regs[0x2208], 4));
    s.r.draw(&s.regs, &[vs.concat(), s.ps.clone()], 1, Indices::Auto(count), &mut s.ram);
    (s.regs[0x2104], s.regs[0x2208]) = (mask, mode);
}

fn exported(s: &mut Scene, len: usize) -> Vec<u8> {
    s.r.before_read(STREAM as usize, len, &mut s.ram);
    s.ram[STREAM as usize..][..len].to_vec()
}

#[test]
fn a_later_draw_reads_what_a_vertex_shader_wrote_to_memory() {
    both(|new| {
        let mut s = new(32, 32);
        let corners = quad(32.0, 32.0).map(|[x, y, ..]| [x, y, 1.0, 1.0]);
        export(&mut s, &corners, 4, 38, 7, 2);
        s.regs[0x4800] = STREAM | 3;
        s.regs[0x2208] = 4;
        s.draw_again(6, 4);
        s.regs[0x4800] = VERTS | 3;
        let bare = s.resolve(32, 32).iter().filter(|&&v| v == 0).count();
        assert_eq!(bare, 0, "software {}", s.software);
        let want: Vec<u8> = corners.iter().flatten().flat_map(|v| v.to_be_bytes()).collect();
        assert_eq!(exported(&mut s, 64), want, "software {}", s.software);
    });
}

#[test]
fn draws_that_write_to_memory_one_after_the_other_also_count_their_samples() {
    both(|new| {
        let mut s = new(32, 32);
        s.regs[0x2104] = 0;
        s.regs[0x2208] = 4;
        s.regs[0x2200] = 2 | 7 << 4;
        s.regs[0x2280] = 0x20_0020;
        s.regs[0x4004..0x4008].copy_from_slice(&[0f32, 1.0, 0.0, 0.0].map(f32::to_bits));
        s.vertices(&[[1.0, 2.0, 3.0, 4.0], [5.0, 6.0, 7.0, 8.0]]);
        let mut address = alu(11, 32, 15, true, 0b100, [0, 1, 0]);
        address[1] = 0b01_10_11_00 << 16;
        // -|r1| > c2, which is 0.
        let mut position = alu(5, 62, 15, true, 0b100, [0x81, 2, 0]);
        position[1] |= 1 << 26;
        let vs = [
            cf(12 << 44 | 3 << 41, exec_end(2, 5, 0b0101)),
            cf(0, 0),
            vfetch2(1, 4, 0, 0b111_111_001_000),
            vfetch2(1, 4, 2, 0b001_000_111_111),
            address,
            alu(0, 33, 15, true, TEMP, [1, 1, 0]),
            position,
        ];
        let start = passed(&mut s);
        // Each doubles what the last one wrote.
        for (from, to) in [(VERTS, STREAM), (STREAM, STREAM + 0x4000), (STREAM + 0x4000, STREAM + 0x8000)] {
            s.regs[0x4800] = from | 3;
            s.regs[0x4000..0x4004].copy_from_slice(&[1 << 30 | to >> 2, 0x4B00_0000, 0x4B07_2602, 0x4B00_0002]);
            s.r.draw(&s.regs, &[vs.concat(), s.ps.clone()], 1, Indices::Auto(2), &mut s.ram);
        }
        let count = passed(&mut s).wrapping_sub(start);
        // Two points of 4 by 4 pixels in a corner each time, of which a
        // quarter shows.
        assert_eq!(count, 3 * 2 * 4, "software {}", s.software);
        let at = STREAM as usize + 0x8000;
        s.r.before_read(at, 32, &mut s.ram);
        let got: Vec<f32> = s.ram[at..at + 32].chunks(4).map(|b| f32::from_be_bytes(b.try_into().unwrap())).collect();
        assert_eq!(got, [8.0, 16.0, 24.0, 32.0, 40.0, 48.0, 56.0, 64.0], "software {}", s.software);
    });
}

/// The card may do such writes earlier, but not before a draw that reads what
/// was there.
#[test]
fn a_draw_reads_memory_as_it_was_before_a_later_one_wrote_there() {
    both(|new| {
        let mut s = new(32, 32);
        // Vertices to draw, or the first texel.
        let corners = quad(32.0, 32.0).map(|[x, y, ..]| [x, y, 0.0, 0.0]);
        s.vertices(&[corners, [[1.0; 4]; 4], [[2.0; 4]; 4]].concat());
        let k = [1 << 31 | 1 << 22 | 2, STREAM | 2 << 6 | 6, 7 << 13 | 7, 0o3210 << 1 | 2 << 23, 0, 1 << 9];
        s.regs[0x4806..0x480C].copy_from_slice(&k);
        s.ps = [cf(exec_end(1, 2, 1), 0), tfetch(0, 0, 1), mov(0, 0)].concat();
        let write = |s: &mut Scene, values: u32| {
            s.regs[0x4800] = (VERTS + 64 * values) | 3;
            export_again(s, 4, 4, 38, 7, 2);
            s.regs[0x4800] = VERTS | 3;
        };
        // The first time its shaders and data go to the card in between.
        for _ in 0..2 {
            write(&mut s, 1);
            s.draw_again(6, 4);
            write(&mut s, 2);
            assert_eq!(s.resolve(32, 32), [1f32.to_bits(); 32 * 32], "texture, software {}", s.software);
            s.vertices(&corners);
        }
        s.regs[0x4807] = TEX | 2 << 6 | 6;
        s.write(TEX, &[7; 0x100]);
        for _ in 0..2 {
            s.vertices(&corners);
            write(&mut s, 0);
            s.regs[0x4800] = STREAM | 3;
            s.draw_again(6, 4);
            write(&mut s, 2);
            assert_eq!(s.resolve(32, 32), [0x0707_0707; 32 * 32], "vertices, software {}", s.software);
        }
    });
}

/// It is copied back ahead of time once the console has done that, and what
/// another draw wrote in the meantime counts, not the copy.
#[test]
fn the_console_may_write_again_and_again_to_what_a_draw_has_written() {
    both(|new| {
        let mut s = new(32, 32);
        for n in 0..4 {
            let v = |k: u32| (10 * n + k) as f32;
            export(&mut s, &[[v(1); 4], [v(2); 4]], 2, 38, 7, 2);
            s.regs[0x2208] = 4;
            s.draw(6, &quad(32.0, 32.0));
            if n % 2 == 1 {
                export(&mut s, &[[v(3); 4], [v(4); 4]], 2, 38, 7, 2);
                s.draw(6, &quad(32.0, 32.0));
            }
            s.write(STREAM, &v(5).to_be_bytes());
            let k = if n % 2 == 1 { 3 } else { 1 };
            let want = [[v(5), v(k), v(k), v(k)], [v(k + 1); 4]];
            let want: Vec<u8> = want.iter().flatten().flat_map(|v| v.to_be_bytes()).collect();
            assert_eq!(exported(&mut s, 32), want, "round {n}, software {}", s.software);
        }
    });
}

/// Copies that nobody asks for make room for others at some point. One that
/// has become too old by then does not count.
#[test]
fn an_old_copy_does_not_replace_what_a_later_draw_wrote() {
    both(|new| {
        for others in 253..=257 {
            let mut s = new(32, 32);
            s.ram = vec![0; 0x20_0000];
            // The console wants to see this one, and writes where draws did.
            s.resolve(32, 32);
            export(&mut s, &[[1.0; 4]], 1, 38, 7, 2);
            s.write(STREAM, &[0; 4]);

            export_again(&mut s, 1, 1, 38, 7, 2);
            for n in 1..=others {
                export_to(&mut s, STREAM + 0x1000 * n, 1, 1, 38, 7, 2);
            }
            s.draw(6, &quad(32.0, 32.0));
            export(&mut s, &[[2.0; 4]], 1, 38, 7, 2);
            s.store(32, 32, 1 << 20 | 6 << 4, 6);
            export_to(&mut s, STREAM + 0x1000, 1, 1, 38, 7, 2);
            assert_eq!(exported(&mut s, 16), 2f32.to_be_bytes().repeat(4), "{others} others, software {}", s.software);
        }
    });
}

/// Particles are moved like this. Each is moved once, and is drawn where it
/// was if it is drawn at the same time.
#[test]
fn vertices_may_be_written_over_what_they_were_read_from() {
    both(|new| {
        let mut s = new(32, 32);
        let corners = quad(8.0, 8.0).map(|[x, y, ..]| [x, y, 1.0, 1.0]);
        s.vertices(&corners);
        let stream = [1 << 30 | VERTS >> 2, 0x4B00_0000, 0x4B07_2602, 0x4B00_0004];
        s.regs[0x4000..0x4004].copy_from_slice(&stream);
        s.regs[0x4004..0x4008].copy_from_slice(&[0f32, 1.0, 0.0, 0.0].map(f32::to_bits));
        let mut address = alu(11, 32, 15, true, 0b100, [0, 1, 0]);
        address[1] = 0b01_10_11_00 << 16;
        let vs = [
            cf(exec_end(2, 6, 0b0101) & !(3 << 44) | 1 << 44, 12 << 44 | 3 << 41),
            cf(exec_end(8, 1, 0), 0),
            vfetch2(1, 4, 0, 0b101_100_001_000),
            vfetch2(2, 4, 0, 0b111_111_001_000),
            mov(62, 1),
            mov(0, 1),
            address,
            alu(0, 33, 15, true, TEMP, [2, 2, 0]),
            mov(0, 1),
        ];
        s.regs[0x2208] = 4;
        s.r.draw(&s.regs, &[vs.concat(), s.ps.clone()], 6, Indices::Auto(4), &mut s.ram);
        s.r.before_read(VERTS as usize, 64, &mut s.ram);
        let got: Vec<f32> = s.ram[VERTS as usize..][..64].as_chunks::<4>().0.iter().map(|b| f32::from_be_bytes(*b)).collect();
        for (n, [x, y, ..]) in corners.iter().enumerate() {
            assert_eq!(got[4 * n..][..2], [2.0 * x, 2.0 * y], "vertex {n}, software {}", s.software);
        }
        let drawn = s.resolve(32, 32).iter().filter(|&&v| v != 0).count();
        assert_eq!(drawn, 64, "software {}", s.software);
    });
}

/// Two corners come from a draw, two from the console, which writes them to
/// the same page afterwards.
#[test]
fn a_page_may_hold_vertices_from_a_shader_and_from_the_console() {
    both(|new| {
        let mut s = new(32, 32);
        let corners = quad(32.0, 32.0).map(|[x, y, ..]| [x, y, 1.0, 1.0]);
        export(&mut s, &corners[..2], 2, 38, 7, 2);
        let bytes = |v: &[[f32; 4]]| -> Vec<u8> { v.iter().flatten().flat_map(|v| v.to_be_bytes()).collect() };
        s.r.before_write(STREAM as usize + 32, 32, &mut s.ram);
        s.ram[STREAM as usize + 32..][..32].copy_from_slice(&bytes(&corners[2..]));
        s.regs[0x4800] = STREAM | 3;
        s.regs[0x2208] = 4;
        s.draw_again(6, 4);
        s.regs[0x4800] = VERTS | 3;
        let bare = s.resolve(32, 32).iter().filter(|&&v| v == 0).count();
        assert_eq!(bare, 0, "software {}", s.software);
        assert_eq!(exported(&mut s, 64), bytes(&corners), "software {}", s.software);
    });
}

#[test]
fn values_go_to_memory_in_the_format_of_the_stream() {
    both(|new| {
        let v = [[1.0, -1.0, 0.5, -2.0], [0.0, 0.25, -0.5, 1.0]];
        let cases: [(u32, u32, u32, &[u8]); 8] = [
            // Four half floats, bytes swapped in pairs.
            (32, 7, 1, &[0x3C, 0, 0xBC, 0, 0x38, 0, 0xC0, 0, 0, 0, 0x34, 0, 0xB8, 0, 0x3C, 0]),
            // The same as fractions of 32767.
            (26, 1, 1, &[0x7F, 0xFF, 0x80, 1, 0x40, 0, 0x80, 1, 0, 0, 0x20, 0, 0xC0, 0, 0x7F, 0xFF]),
            // Fractions of 65535: no sign.
            (26, 0, 1, &[0xFF, 0xFF, 0, 0, 0x80, 0, 0, 0, 0, 0, 0x40, 0, 0, 0, 0xFF, 0xFF]),
            // Whole numbers.
            (26, 3, 1, &[0, 1, 0xFF, 0xFF, 0, 1, 0xFF, 0xFE, 0, 0, 0, 0, 0xFF, 0xFF, 0, 1]),
            (6, 0, 2, &[0, 0x80, 0, 0xFF, 0xFF, 0, 0x40, 0]),
            (7, 1, 2, &[0xD0, 0x08, 0x05, 0xFF, 0x70, 0x02, 0x00, 0x00]),
            // Two elements in a word.
            (10, 0, 0, &[0xFF, 0, 0, 0x40]),
            (37, 7, 4, &[0xBF, 0x80, 0, 0, 0x3F, 0x80, 0, 0, 0x3E, 0x80, 0, 0, 0, 0, 0, 0]),
        ];
        for (format, number, endian, want) in cases {
            let mut s = new(32, 32);
            export(&mut s, &v, 2, format, number, endian);
            let got = exported(&mut s, want.len() + 4);
            assert_eq!(got, [want, &[0; 4]].concat(), "format {format}, number {number}, software {}", s.software);
        }
    });
}

#[test]
fn a_vertex_may_write_to_several_streams() {
    both(|new| {
        let mut s = new(32, 32);
        s.regs[0x2104] = 0;
        s.regs[0x2208] = 4;
        for (c, at) in [(0, STREAM), (2, STREAM + 0x4000)] {
            let stream = [1 << 30 | at >> 2, 0x4B00_0000, 0x4B07_2600, 0x4B00_0004];
            s.regs[0x4000 + 4 * c..][..4].copy_from_slice(&stream);
        }
        for (c, each) in [(1, 1.0f32), (3, 2.0)] {
            s.regs[0x4001 + 4 * c] = each.to_bits();
        }
        let address = |each, stream| {
            let mut w = alu(11, 32, 15, true, 0b100, [0, each, stream]);
            w[1] = 0b01_10_11_00 << 16;
            w
        };
        let memory = 12 << 44 | 3 << 41;
        let vs = [
            cf(memory, 1 << 44 | 2 << 12 | 2),
            cf(memory, exec_end(4, 3, 0)),
            // Element n is the number of the vertex.
            address(1, 0),
            mov(33, 0),
            // Element 2n is constant 1, and the one after it the number.
            address(3, 2),
            alu(2, 33, 15, true, 0, [1, 1, 0]),
            mov(34, 0),
        ];
        s.r.draw(&s.regs, &[vs.concat(), s.ps.clone()], 1, Indices::Auto(2), &mut s.ram);
        for (at, want) in [(0, &[[0.0, 0.0], [1.0, 0.0], [0.0, 0.0]][..]), (0x4000, &[[0.0, 1.0], [0.0, 0.0], [0.0, 1.0], [1.0, 0.0]])] {
            for (n, want) in want.iter().enumerate() {
                let at = STREAM as usize + at + 16 * n;
                s.r.before_read(at, 8, &mut s.ram);
                let got = [0, 4].map(|c| f32::from_le_bytes(s.ram[at + c..][..4].try_into().unwrap()));
                assert_eq!(got, *want, "element {n} at {at:#x}, software {}", s.software);
            }
        }
    });
}

#[test]
fn nothing_is_written_past_the_end_of_a_stream() {
    both(|new| {
        let mut s = new(32, 32);
        s.write(STREAM, &[0x55; 64]);
        export(&mut s, &[[1.0; 4]; 4], 2, 38, 7, 0);
        assert_eq!(exported(&mut s, 64)[32..], [0x55; 32], "software {}", s.software);
        // Memory the card has newest is not lost where a processor writes.
        s.write(STREAM + 8, &[7; 4]);
        let got = exported(&mut s, 32);
        assert_eq!((&got[..4], &got[8..12]), (&1f32.to_le_bytes()[..], &[7; 4][..]), "software {}", s.software);
    });
}

/// Cover `w` by `h` pixels with a shader that writes r0 to memory as element
/// `index` * r0 of a stream, unless a component of it is above that of `limit`.
fn export_pixels(s: &mut Scene, [w, h]: [f32; 2], corners: [[f32; 2]; 4], room: u32, index: [f32; 4], limit: [f32; 4]) {
    let stream = [1 << 30 | STREAM >> 2, 0x4B00_0000, 0x4B07_2602, 0x4B00_0000 | room];
    s.regs[0x4400..0x4404].copy_from_slice(&stream);
    for (n, c) in [[0.0, 1.0, 0.0, 0.0], limit, index].into_iter().enumerate() {
        s.regs[0x4404 + 4 * n..][..4].copy_from_slice(&c.map(f32::to_bits));
    }
    let mut address = alu(11, 32, 15, true, 0b100, [1, 1, 0]);
    address[1] = 0b01_10_11_00 << 16;
    let ps = [
        cf(12 << 44 | 3 << 41, exec_end(2, 5, 0)),
        cf(0, 0),
        alu(25, 2, 15, false, 0b100, [0, 2, 0]),
        alu(15, 1, 15, false, 0b100, [0, 3, 0]),
        address,
        mov(33, 0),
        mov(0, 0),
    ];
    let before = std::mem::replace(&mut s.ps, ps.concat());
    let mut verts = quad(w, h);
    verts.iter_mut().zip(corners).for_each(|(v, c)| (v[2], v[3]) = (c[0], c[1]));
    s.draw(6, &verts);
    s.ps = before;
}

#[test]
fn pixels_write_to_memory_unless_they_are_killed() {
    both(|new| {
        // The last one is hidden: its depth test never passes.
        for (mask, depth, samples) in [(15, 0, 0), (15, 0, 2), (0, 0, 0), (0, 2, 0)] {
            let mut s = new(16, 16);
            s.regs[0x2000] |= samples << 16;
            s.regs[0x2104] = mask;
            s.regs[0x2200] = depth;
            let corners = quad(16.0, 16.0).map(|[x, y, ..]| [x, y]);
            export_pixels(&mut s, [16.0; 2], corners, 256, [1.0, 16.0, 0.0, 0.0], [7.5, 1e9, 1e9, 1e9]);
            for (n, element) in exported(&mut s, 4096).chunks(16).enumerate() {
                let got: Vec<f32> = element.chunks(4).map(|b| f32::from_be_bytes(b.try_into().unwrap()).round()).collect();
                let want = if n % 16 < 8 { [(n % 16) as f32, (n / 16) as f32, 0.0, 1.0] } else { [0.0; 4] };
                assert_eq!(got, want, "pixel {n}, mask {mask}, depth {depth}, samples {samples}, software {}", s.software);
            }
        }
    });
}

#[test]
fn what_pixels_write_to_memory_is_there_for_later_draws_only() {
    both(|new| {
        let mut s = new(32, 32);
        s.verts = STREAM;
        s.vertices(&quad(32.0, 32.0).map(|[x, y, ..]| [x, y, 1.0, 1.0]));
        s.verts = VERTS;
        let covered = |s: &mut Scene| s.resolve(32, 32).iter().filter(|&&v| v != 0).count();
        let from_stream = |s: &mut Scene| {
            s.regs[0x4800] = STREAM | 3;
            s.regs[0x2208] = 4;
            s.draw_again(6, 4);
            s.regs[0x4800] = VERTS | 3;
        };
        from_stream(&mut s);
        // The corners of the left half, each from one of four pixels.
        s.regs[0x2104] = 0;
        let corners = quad(2.0, 2.0).map(|[x, y, ..]| [x * 16.0 - 0.5, y * 32.0 - 0.5]);
        export_pixels(&mut s, [2.0; 2], corners, 4, [1.0 / 16.0, 2.0 / 32.0, 0.0, 1.0 / 16.0], [1e9; 4]);
        s.regs[0x2104] = 15;
        assert_eq!(covered(&mut s), 32 * 32, "software {}", s.software);
        s.store(32, 32, 1 << 20 | 1 << 8 | 6 << 4, 6);
        assert_eq!(covered(&mut s), 0, "software {}", s.software);
        from_stream(&mut s);
        assert_eq!(covered(&mut s), 16 * 32, "software {}", s.software);
    });
}

#[test]
fn point_sprites_have_coordinates_across_the_square() {
    both(|new| {
        let mut s = new(32, 32);
        s.regs[0x2280] = 16 * 8 << 16 | 16 * 8; // half of 16 pixels, in sixteenths
        s.regs[0x2180] |= 1 << 18;
        s.regs[0x2181] = 0;
        // r0 = x, y, s, t; show s and t as red and green.
        let mut show = mov(0, 0);
        show[1] = 0b10 | 0b10 << 2 | 0b10 << 4 | 0b10 << 6;
        show[1] = show[1] << 16 | show[1] << 8;
        s.ps = [cf(exec_end(1, 1, 0), 0), show].concat();
        s.draw(1, &[[15.5, 15.5, 0.0, 0.0]]);
        let out = s.resolve(32, 32);
        for (n, v) in out.into_iter().enumerate() {
            let (x, y) = (n % 32, n / 32);
            let inside = |v: usize| (8..24).contains(&v);
            if !(inside(x) && inside(y)) {
                assert_eq!(v, 0, "pixel {x}, {y}");
                continue;
            }
            let want = |v: usize| ((v - 8) as f32 + 0.5) / 16.0 * 255.0;
            let (red, green) = ((v & 255) as f32, (v >> 8 & 255) as f32);
            assert!((red - want(x)).abs() <= 1.0 && (green - want(y)).abs() <= 1.0, "pixel {x}, {y}: {red} {green}");
        }
    });
}

#[test]
fn small_texels_are_swapped_in_whole_dwords() {
    both(|new| {
        // An 8-bit texture with 8-in-32 swapping: the texel at address a is
        // the byte at a ^ 3.
        let mut s = new(32, 32);
        for n in 0..32 * 32u32 {
            let at = TEX + (tiled_2d(n % 32, n / 32, 32, 0) ^ 3);
            s.write(at, &[(n * 7) as u8]);
        }
        let k = [1 << 31 | 1 << 22 | 2, TEX | 2 << 6 | 2, 31 << 13 | 31, 2 << 23, 0, 1 << 9];
        s.regs[0x4806..0x480C].copy_from_slice(&k);
        s.ps = [cf(exec_end(1, 2, 1), 0), tfetch(0, 0, 1), mov(0, 0)].concat();
        s.draw(6, &quad(32.0, 32.0));
        for (n, v) in s.resolve(32, 32).into_iter().enumerate() {
            assert_eq!(v & 255, (n * 7) as u32 & 255, "texel {n}");
        }
    });
}

/// Draws a level of a texture with 8 bits a texel whose rows follow each other, and returns
/// its first wrong texel. `rows` has each level's place in memory and the bytes from row to row.
fn first_wrong_texel(new: &dyn Fn(u32, u32) -> Scene, [w, h]: [u32; 2], pitch: u32, rows: &[(u32, u32)], level: u32) -> Option<(u32, u32)> {
    const MIPS: u32 = 0x2_0000;
    let value = |level: u32, x: u32, y: u32| (x * 3 + y * 5 + level * 50) as u8;
    let (across, down) = (w >> level, h >> level);
    let mut s = new(across, down);
    for (n, &(at, row)) in (0..).zip(rows) {
        for y in 0..h >> n {
            let texels: Vec<u8> = (0..w >> n).map(|x| value(n, x, y)).collect();
            s.write(if n == 0 { TEX } else { MIPS } + at + y * row, &texels);
        }
    }
    let last = rows.len() as u32 - 1;
    let k = [(pitch / 32) << 22 | 2, TEX | 2, (h - 1) << 13 | (w - 1), 0, level << 2 | last << 6, MIPS | 1 << 9];
    s.regs[0x4806..0x480C].copy_from_slice(&k);
    s.ps = [cf(exec_end(1, 2, 1), 0), tfetch(0, 0, 1), mov(0, 0)].concat();
    s.draw(6, &quad(across as f32, down as f32));
    let out = s.resolve(across, down);
    (0..across * down).map(|n| (n % across, n / across)).find(|&(x, y)| out[(y * across + x) as usize] as u8 != value(level, x, y))
}

/// The films of Call of Duty: Black Ops II are 1920 bytes wide, and so are their rows.
#[test]
fn rows_of_a_picture_are_as_long_as_its_constant_says() {
    both(|new| {
        for pitch in [96, 128, 256] {
            assert_eq!(first_wrong_texel(new, [96, 32], pitch, &[(0, pitch)], 0), None, "pitch {pitch}");
        }
    });
}

#[test]
fn rows_of_smaller_levels_take_256_bytes_or_more() {
    both(|new| {
        // The second level has 64 rows, and the third begins behind them.
        let rows = [(0, 256), (0, 256), (64 * 256, 256)];
        for level in 0..3 {
            assert_eq!(first_wrong_texel(new, [128, 128], 256, &rows, level), None, "level {level}");
        }
    });
}

#[test]
fn slices_of_a_volume_follow_each_other() {
    both(|new| {
        let value = |x: u32, y: u32, z: u32| (x * 3 + y * 5 + z * 7) as u8;
        let mut s = new(32, 32);
        s.write(TEX, &(0..32 * 32 * 32).map(|n| value(n % 32, n / 32 % 32, n / 1024)).collect::<Vec<_>>());
        s.regs[0x4806..0x480C].copy_from_slice(&[1 << 22 | 2, TEX | 2, 31 << 22 | 31 << 11 | 31, 0, 0, 2 << 9]);
        // Each column of the picture is from the slice with its number.
        let mut fetch = tfetch(0, 0, 1);
        fetch[0] = fetch[0] & !(0b11_11_11 << 26) | 0b00_01_00 << 26;
        fetch[2] = 2 << 14;
        s.ps = [cf(exec_end(1, 2, 1), 0), fetch, mov(0, 0)].concat();
        s.draw(6, &quad(32.0, 32.0));
        let out = s.resolve(32, 32);
        let wrong = (0..32 * 32).find(|&n| out[n as usize] as u8 != value(n % 32, n / 32, n % 32));
        assert_eq!(wrong.map(|n| (n % 32, n / 32)), None, "software {}", s.software);
    });
}

#[test]
fn texels_are_picked_by_their_number() {
    both(|new| {
        // The pixel position, a whole number, as an unnormalized coordinate:
        // it lies on the edge between two texels.
        let mut s = new(160, 120);
        let texels = s.texture(160, 120);
        s.regs.copy_within(0x4800..0x4806, 0x4806);
        s.regs[0x4800] = VERTS | 3;
        s.regs[0x4801] = SIZE;
        s.regs[0x2180] |= 1 << 18;
        let mut fetch = tfetch(0, 0, 1);
        fetch[0] |= 1 << 25;
        // Its sign says which way the triangle faces.
        let positive = alu(2, 0, 15, false, TEMP, [0x80, 0x80, 0]);
        s.ps = [cf(exec_end(1, 3, 0b0100), 0), positive, fetch, mov(0, 0)].concat();
        s.draw(6, &quad(160.0, 120.0));
        let out = s.resolve(160, 120);
        let wrong = out.iter().zip(&texels).filter(|(a, b)| a != b).count();
        assert_eq!(wrong, 0, "of {} pixels, software {}", out.len(), s.software);
    });
}

struct Noise(u32);

impl Noise {
    fn next(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(0x915F_77F5).wrapping_add(0x9E37_79B9);
        self.0 ^ self.0 >> 15
    }
    fn below(&mut self, n: u32) -> u32 {
        self.next() % n
    }
    fn unit(&mut self) -> f32 {
        self.below(1 << 20) as f32 / (1 << 20) as f32
    }
}

#[test]
fn triangles_of_one_draw_are_drawn_in_order() {
    let mut noise = Noise(5);
    for n in 0..240 {
        // Small and large ones, many over each other.
        let corners: Vec<[f32; 4]> = (0..20)
            .flat_map(|k| {
                let size = [3.0, 9.0, 40.0][k % 3];
                let (x, y) = (noise.unit() * 32.0 - size / 2.0, noise.unit() * 32.0 - size / 2.0);
                [(); 3].map(|_| [x + noise.unit() * size, y + noise.unit() * size, noise.unit(), noise.unit()])
            })
            .collect();
        let (target, dest) = [(0, 6), (7, 32), (3, 7)][n % 3];
        let blend = [0x0001_0001, 0x0706_0706, 0x0101_0101][n / 3 % 3];
        let depth = [0, 2 | 4 | noise.below(8) << 4, noise.next() & 0xFFF_FF7F & !(1 << 3)][n / 9 % 3];
        let test = [0, 8 | 4, 16][n / 27 % 3];
        let mask = if n % 5 == 0 { noise.below(15) + 1 } else { 15 };
        let (msaa, stencil) = (noise.below(3), noise.next() & 0xFF_FFFF);
        // Depth in tiles of its own, in those of the colour, or in some of them.
        let place = [100, 0, 1][n / 5 % 3];
        let [together, apart] = [true, false].map(|together| {
            let mut s = Scene::new(32, 32, None);
            s.z = true;
            // All four channels from z and w: z, w, w, z.
            let mut out = mov(0, 0);
            out[1] = (3 << 4 | 1 << 6) << 16 | (3 << 4 | 1 << 6) << 8;
            s.ps = [cf(exec_end(1, 1, 0), 0), out].concat();
            let set = [
                (0x2000, 80 | msaa << 16),
                (0x2001, target << 16),
                (0x2002, place),
                (0x2104, mask),
                (0x210C, stencil),
                (0x210D, stencil),
                (0x210E, 0.5f32.to_bits()),
                (0x2200, depth),
                (0x2201, blend),
                (0x2202, test),
            ];
            set.into_iter().for_each(|(r, v)| s.regs[r] = v);
            if together {
                s.draw(4, &corners);
            } else {
                corners.as_chunks::<3>().0.iter().for_each(|t| s.draw(4, t));
            }
            s.regs[0x2200] = 0;
            let count = passed(&mut s);
            s.z = false;
            [s.copy(32, 32, 1 << 20, dest), s.copy(32, 32, 1 << 20 | 4, 22), vec![count]]
        });
        assert!(together == apart, "{n}: target {target} blend {blend:x} depth {depth:x} at {place} test {test} mask {mask} msaa {msaa}");
    }
}

/// A scene for each renderer. None without a graphics card.
fn sides() -> Option<[Scene; 2]> {
    let card = Card::open().ok()?;
    Some([None, Some(card)].map(|c| Scene::new(32, 32, c)))
}

fn results(sides: &mut [Scene; 2], test: &dyn Fn(&mut Scene) -> Vec<u32>) -> [Vec<u32>; 2] {
    sides.each_mut().map(|s| {
        let regs = s.regs.clone();
        let out = test(s);
        s.regs = regs;
        out
    })
}

fn half(v: u32) -> f32 {
    xe_gpu::format::half::to_f32(v as u16)
}

/// Largest difference between fields of `bits` bits.
fn apart(a: u32, b: u32, bits: &[u32]) -> u32 {
    let mut at = 0;
    let fields = bits.iter().map(|&n| {
        let f = |v: u32| (v as u64 >> at & ((1 << n) - 1)) as u32;
        let d = f(a).abs_diff(f(b));
        at += n;
        d
    });
    fields.max().unwrap()
}

#[test]
fn blending_agrees() {
    let factors = [0, 1, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
    let Some(mut sides) = sides() else { return };
    let mut noise = Noise(1);
    let mut bad = Vec::new();
    for n in 0..240 {
        // Target format, the texture format it resolves to, its fields.
        let (target, dest, fields): (u32, u32, &[u32]) =
            [(0, 6, &[8; 4][..]), (2, 7, &[10, 10, 10, 2]), (1, 6, &[8; 4]), (6, 31, &[16; 2]), (3, 7, &[10, 10, 10, 2]), (14, 36, &[32])]
                [n % 6];
        let mut control = 0;
        for part in [0, 16] {
            let pick = |noise: &mut Noise| loop {
                let f = factors[noise.below(15) as usize];
                if target != 3 || !matches!(f, 8..=11 | 16) {
                    return f;
                }
            };
            // The host's stand-in for 7e3 float keeps what subtracting
            // leaves below 0, and alpha with more than 2 bits.
            let operation = if target == 3 { [0, 2, 3][noise.below(3) as usize] } else { noise.below(5) };
            control |= (pick(&mut noise) | operation << 5 | pick(&mut noise) << 8) << part;
        }
        let mask = if n % 5 == 0 { noise.below(15) + 1 } else { 15 };
        let constant: [f32; 4] = std::array::from_fn(|_| noise.unit());
        let layers: Vec<[f32; 2]> = (0..4).map(|_| [noise.unit(), noise.unit()]).collect();
        let run = |s: &mut Scene| {
            s.regs[0x2001] = target << 16;
            // All four channels from u and v: u, v, v, u.
            let mut out = mov(0, 0);
            out[1] = (3 << 4 | 1 << 6) << 16 | (3 << 4 | 1 << 6) << 8;
            s.ps = [cf(exec_end(1, 1, 0), 0), out].concat();
            for c in 0..4 {
                s.regs[0x2105 + c] = constant[c].to_bits();
            }
            for (k, l) in layers.iter().enumerate() {
                s.regs[0x2201] = if k == 0 { 0x0001_0001 } else { control };
                s.regs[0x2104] = if k == 0 { 15 } else { mask };
                let v = |x: f32, y: f32| [x - 0.5, y - 0.5, l[0] * (x + 1.0) / 33.0, l[1] * (y + 1.0) / 33.0];
                s.draw(5, &[v(0.0, 0.0), v(32.0, 0.0), v(32.0, 32.0), v(0.0, 32.0)]);
            }
            s.copy(32, 32, 1 << 20, dest)
        };
        let [a, b] = results(&mut sides, &run);
        let mut wrong = Vec::new();
        for (at, (a, b)) in a.into_iter().zip(b).enumerate() {
            // Each of three layers may round the other way, and what is
            // left may be scaled up by the gamma curve or a small exponent.
            let near = |x: f32, y: f32, room: f32| (x - y).abs() <= room * x.abs().max(1.0);
            let d = if target == 14 {
                !near(f32::from_bits(a), f32::from_bits(b), 1e-5) as u32 * 99
            } else if target == 6 {
                (!near(half(a), half(b), 0.004) || !near(half(a >> 16), half(b >> 16), 0.004)) as u32 * 99
            } else {
                apart(a, b, fields)
            };
            let room = match target {
                1 => 9,
                3 => 24,
                _ => 3,
            };
            if d > room {
                wrong.push((at, a, b));
            }
        }
        // Two bits of alpha that go the other way change what they scale.
        if wrong.len() > if matches!(target, 2 | 3) { 100 } else { 0 } {
            bad.push(format!("format {target} blend {control:08x} mask {mask:x}: {}, first {:08x?}", wrong.len(), wrong[0]));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn depth_and_stencil_agree() {
    let Some(mut sides) = sides() else { return };
    let mut noise = Noise(2);
    let mut bad = Vec::new();
    for n in 0..200 {
        let float = n % 2;
        let msaa = n % 3;
        let layers: Vec<(u32, u32, [f32; 4])> = (0..4)
            .map(|k| {
                let control = if k == 0 { 0x777 } else { noise.next() & 0xFFF_FF7F & !(1 << 3) };
                let mut z = std::array::from_fn(|_| noise.unit() * if float == 1 { 1.9 } else { 1.0 });
                if msaa != 0 {
                    // The host's samples are elsewhere in the pixel, so
                    // slopes give them other depths.
                    z = [z[0]; 4];
                }
                // Everywhere the same reference: the host has one for both.
                (control, noise.next() & 0xFF_FFFF, z)
            })
            .collect();
        let run = |s: &mut Scene| {
            s.regs[0x2000] |= msaa << 16;
            s.regs[0x2002] = 200 | float << 16;
            s.regs[0x2104] = 0;
            s.regs[0x2282] = 0;
            for (control, stencil, z) in &layers {
                s.regs[0x2200] = *control;
                s.regs[0x210C] = *stencil;
                s.regs[0x210D] = *stencil;
                // The third coordinate is the depth here.
                s.z = true;
                s.draw(5, &[[-0.5, -0.5, z[0], 0.0], [31.5, -0.5, z[1], 0.0], [31.5, 31.5, z[2], 0.0], [-0.5, 31.5, z[3], 0.0]]);
                s.z = false;
            }
            s.regs[0x2200] = 0;
            s.copy(32, 32, 1 << 20 | 4, 22)
        };
        let [a, b] = results(&mut sides, &run);
        // Where surfaces cross, either may win.
        let wrong = a.iter().zip(&b).filter(|(a, b)| a != b);
        let far = wrong.clone().filter(|(a, b)| (*a & 0xFF) != (*b & 0xFF) || (*a >> 8).abs_diff(*b >> 8) > 8).count();
        let first = wrong.clone().next();
        if far > 12 {
            bad.push(format!("{n}: {far} of 1024, first {first:08x?}, {layers:x?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn texture_formats_agree() {
    let Some(mut sides) = sides() else { return };
    let mut noise = Noise(3);
    let mut bad = Vec::new();
    let formats = [
        0, 1, 2, 3, 4, 5, 6, 7, 10, 11, 12, 15, 16, 17, 18, 19, 20, 22, 23, 24, 25, 26, 30, 31, 32, 33, 34, 35, 36, 37, 38, 49, 58, 59, 60,
        61,
    ];
    for n in 0..formats.len() as u32 * 8 {
        let format = formats[n as usize % formats.len()];
        let tiled = noise.below(4) != 0;
        let endian = noise.below(4);
        let float = matches!(format, 23 | 30..=32 | 36..=38);
        let signs = if float || noise.below(2) == 0 { 0 } else { noise.below(256) };
        let swizzle = noise.below(1 << 12) & 0o3333 | (noise.below(4) == 0) as u32 * 0o5000;
        let linear = noise.below(2) * 5;
        let clamp = [0, 1, 2, 3, 6][noise.below(5) as usize];
        let zoom = [0.4, 1.0, 1.7, 3.0][noise.below(4) as usize];
        let seed = noise.next();
        let run = |s: &mut Scene| {
            let mut noise = Noise(seed);
            let bytes: Vec<u8> = (0..0x8000)
                .flat_map(|_| {
                    // Floats stay near 1, where the comparison means something.
                    let v = noise.next();
                    match format {
                        36..=38 => (v & 0x807F_FFFF | 0x3F00_0000).swap_bytes(),
                        30..=32 => v & 0x83FF_83FF | 0x3800_3800,
                        _ => v,
                    }
                    .to_le_bytes()
                })
                .collect();
            let endian = match format {
                36..=38 => 2,
                30..=32 => 0,
                _ => endian,
            };
            s.write(TEX, &bytes);
            let k = [
                (tiled as u32) << 31 | 4 << 22 | clamp << 10 | clamp << 13 | signs << 2 | 2,
                TEX | endian << 6 | format,
                63 << 13 | 63,
                swizzle << 1 | linear << 19,
                0,
                1 << 9,
            ];
            s.regs[0x4806..0x480C].copy_from_slice(&k);
            // Wide enough for every value, and fine enough for all of them.
            s.regs[0x2001] = 7 << 16;
            s.ps = [cf(exec_end(1, 2, 1), 0), tfetch(0, 0, 1), mov(0, 0)].concat();
            let v = |x: f32, y: f32| [x * 32.0 - 0.5, y * 32.0 - 0.5, (x - 0.3) * zoom, (y - 0.3) * zoom];
            s.draw(5, &[v(0.0, 0.0), v(1.0, 0.0), v(1.0, 1.0), v(0.0, 1.0)]);
            // Red and green, then blue and alpha.
            let low = s.copy(32, 32, 1 << 20, 31);
            s.regs[0x231B] = 0;
            let mut turn = mov(0, 0);
            turn[1] = 0b10_10_10_10 << 16 | 0b10_10_10_10 << 8;
            s.ps = [cf(exec_end(1, 2, 1), 0), tfetch(0, 0, 1), turn].concat();
            s.draw(5, &[v(0.0, 0.0), v(1.0, 0.0), v(1.0, 1.0), v(0.0, 1.0)]);
            [low, s.copy(32, 32, 1 << 20, 31)].concat()
        };
        let [a, b] = results(&mut sides, &run);
        let far = |a: u32, b: u32| [(a, b), (a >> 16, b >> 16)].iter().map(|&(a, b)| (half(a) - half(b)).abs()).fold(0.0, f32::max);
        // The card's filters have 8 bits of precision.
        let room = if linear != 0 { 0.02 } else { 0.004 };
        let wrong: Vec<_> = (0..a.len()).filter(|&n| far(a[n], b[n]) > room).collect();
        // Nearest texels may tip over where a coordinate lands on a border.
        if wrong.len() <= 40 {
            continue;
        }
        bad.push(format!(
            "format {format} tiled {tiled} endian {endian} signs {signs:x} swizzle {swizzle:o} linear {linear} clamp {clamp} zoom {zoom}: \
             {} wrong, first {:?}",
            wrong.len(),
            wrong.first().map(|&n| (n, half(a[n]), half(a[n] >> 16), half(b[n]), half(b[n] >> 16)))
        ));
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

#[test]
fn tiled_addresses_cover_the_surface_once() {
    for log2 in 0..5 {
        let mut seen = vec![false; 128 * 64];
        for n in 0..128 * 64 {
            let a = tiled_2d(n % 128, n / 128, 128, log2);
            assert_eq!(a & ((1 << log2) - 1), 0);
            assert!(!std::mem::replace(&mut seen[(a >> log2) as usize], true));
        }
    }
    for log2 in 0..4 {
        let mut seen = vec![false; 32 * 32 * 8];
        for n in 0..32 * 32 * 8 {
            let a = tiled_3d(n % 32, n / 32 % 32, n / 1024, 32, 32, log2);
            assert!(!std::mem::replace(&mut seen[(a >> log2) as usize], true));
        }
    }
}

#[test]
fn pipelines_are_known_to_the_next_run() {
    let Ok(card) = Card::open() else {
        eprintln!("skipped: no graphics card");
        return;
    };
    let dir = std::env::temp_dir().join(format!("xe-gpu-pipelines-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let run = |masks: &[u32]| {
        let mut s = Scene::new(32, 32, Some(card.clone()));
        s.r.remember(Some(&dir));
        for &m in masks {
            s.regs[0x2104] = m;
            s.draw(6, &quad(32.0, 32.0));
        }
        s.resolve(32, 32)
    };
    let file = dir.join("pipelines");
    let picture = run(&[3, 15]);
    let first = std::fs::read(&file).unwrap();
    // Nothing is new to it, whatever comes first.
    assert_eq!(run(&[15, 3, 15]), picture);
    assert_eq!(std::fs::read(&file).unwrap(), first);
    // The end of a line that was never finished.
    std::fs::write(&file, &first[..first.len() - 5]).unwrap();
    assert_eq!(run(&[3, 15]), picture);
    assert_eq!(std::fs::read(&file).unwrap(), first);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn only_objects_are_left_out_until_their_shaders_are_built() {
    let Ok(card) = Card::open() else {
        eprintln!("skipped: no graphics card");
        return;
    };
    let new = |hasty, depth| {
        let mut s = Scene::new(32, 32, Some(card.clone()));
        s.r.hasty(hasty);
        s.regs[0x2002] = 100;
        s.regs[0x2200] = depth;
        s
    };
    let once = |hasty, depth| {
        let mut s = new(hasty, depth);
        s.draw(6, &quad(32.0, 32.0));
        s.resolve(32, 32)
    };
    let picture = once(false, 0);
    let (always, at_least) = (2 | 7 << 4, 2 | 6 << 4);
    for (hasty, depth) in [(true, 0), (true, always), (false, at_least)] {
        assert!(once(hasty, depth) == picture, "hasty {hasty}, depth control {depth:#x}");
    }

    let mut s = new(true, at_least);
    let shown = (0..100_000).any(|_| {
        s.draw(6, &quad(32.0, 32.0));
        let now = s.resolve(32, 32);
        assert!(now == picture || now.iter().all(|&p| p == 0), "either there or not");
        now == picture
    });
    assert!(shown, "it comes in the end");
}
