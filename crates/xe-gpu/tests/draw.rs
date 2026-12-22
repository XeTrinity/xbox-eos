//! Whole draws: microcode, vertex and texture fetches, rasterization,
//! blending and resolves.

use xe_gpu::fetch::{tiled_2d, tiled_3d};
use xe_gpu::{Indices, Renderer};

const VERTS: u32 = 0x1000;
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
    r: Renderer,
    ps: Vec<u32>,
}

impl Scene {
    fn new(w: u32, h: u32) -> Scene {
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
            (0x4801, 2),
        ] {
            regs[r] = v;
        }
        Scene { regs, ram: vec![0; 0x10_0000], r: Renderer::default(), ps: [cf(exec_end(1, 1, 0), 0), mov(0, 0)].concat() }
    }

    /// Draw vertices of x, y, u, v.
    fn draw(&mut self, prim: u32, verts: &[[f32; 4]]) {
        for (n, v) in verts.iter().flatten().enumerate() {
            let a = VERTS as usize + 4 * n;
            self.ram[a..a + 4].copy_from_slice(&v.to_be_bytes());
        }
        // Position goes out as x, y, 0, 1 and texture coordinates as u, v, 0, 1.
        let vs = [
            cf(exec_end(1, 4, 0b0101), 0),
            vfetch2(1, 4, 0, 0b101_100_001_000),
            vfetch2(2, 4, 2, 0b101_100_001_000),
            mov(62, 1),
            mov(0, 2),
        ]
        .concat();
        self.regs[0x2208] = if self.regs[0x2208] == 6 { 6 } else { 4 };
        let code = [vs, self.ps.clone()];
        self.r.draw(&self.regs, &code, prim, Indices::Auto(verts.len() as u32), &mut self.ram);
    }

    /// Resolve the target and read it back as dwords.
    fn resolve(&mut self, w: u32, h: u32) -> Vec<u32> {
        let set = [(0x2208, 6), (0x2318, 1 << 20 | 6 << 4), (0x2319, DEST), (0x231A, h << 16 | w), (0x231B, 6 << 7)];
        for (r, v) in set {
            self.regs[r] = v;
        }
        let (r, b) = (w as f32 - 0.5, h as f32 - 0.5);
        self.draw(8, &[[-0.5, -0.5, 0.0, 0.0], [r, -0.5, 0.0, 0.0], [r, b, 0.0, 0.0]]);
        self.regs[0x2208] = 4;
        let at = |x, y| (DEST + tiled_2d(x, y, w, 2)) as usize;
        (0..w * h).map(|n| u32::from_le_bytes(self.ram[at(n % w, n / w)..][..4].try_into().unwrap())).collect()
    }

    /// A tiled 8888 texture of noise in slot 0; returns its texels.
    fn texture(&mut self, w: u32, h: u32) -> Vec<u32> {
        let mut seed = 0x1234_5678u32;
        let mut out = Vec::new();
        for n in 0..w * h {
            seed = seed.wrapping_mul(0x915F_77F5).wrapping_add(0x9E37_79B9);
            let v = seed ^ seed >> 15;
            let a = (TEX + tiled_2d(n % w, n / w, w, 2)) as usize;
            self.ram[a..a + 4].copy_from_slice(&v.to_be_bytes());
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
    for msaa in 0..3 {
        let mut s = Scene::new(64, 32);
        s.regs[0x2000] |= msaa << 16;
        let texels = s.texture(64, 32);
        // The vertex constant lives in the same slot, so give vertices slot 1.
        s.regs[0x4806] = VERTS | 3;
        s.regs[0x4807] = 2;
        let vs = |slot: u32, dst, off| {
            let mut w = vfetch2(dst, 4, off, 0b101_100_001_000);
            w[0] |= slot << 20;
            w
        };
        let code = [
            [cf(exec_end(1, 4, 0b0101), 0), vs(1, 1, 0), vs(1, 2, 2), mov(62, 1), mov(0, 2)].concat(),
            s.ps.clone(),
        ];
        for (n, v) in quad(64.0, 32.0).iter().flatten().enumerate() {
            let a = VERTS as usize + 4 * n;
            s.ram[a..a + 4].copy_from_slice(&v.to_be_bytes());
        }
        s.regs[0x2208] = 4;
        s.r.draw(&s.regs, &code, 6, Indices::Auto(4), &mut s.ram);
        s.regs[0x4800] = VERTS | 3;
        s.regs[0x4801] = 2;
        assert_eq!(s.resolve(64, 32), texels, "msaa {msaa}");
        // `edram_link.rs` recognises images by this hash: if it changes,
        // the hashes there must be recorded again or boots end in E74.
        assert_eq!(s.r.hash, 0xFFB2_4467_5D62_CF23);
    }
}

#[test]
fn shared_edges_are_drawn_once() {
    // A fan around an off-grid centre, added into the target: every pixel
    // must get exactly one layer.
    let mut s = Scene::new(64, 64);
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
}

#[test]
fn depth_test_keeps_the_nearer_surface() {
    // The depth clear and a constant depth come from the rectangle's z,
    // which these vertices leave at 0; compare against a cleared 1.0.
    let mut s = Scene::new(32, 32);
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
}

#[test]
fn window_offset_moves_scissor_and_vertices() {
    let mut s = Scene::new(32, 32);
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
}

#[test]
fn loops_predicates_and_relative_constants() {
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
    let ps = [
        cf(start, body),
        cf(end, last),
        [0; 3],
        [0; 3],
        sum,
        pred,
        on(mov(0, 1), 1),
        on(mov(0, 0), 0),
        mov(1, 1),
    ]
    .concat();
    let mut s = Scene::new(32, 32);
    s.ps = ps;
    s.regs[0x4908] = 4 | 2 << 16; // four times, aL = 0, 2, 4, 6
    for n in 0..8 {
        s.regs[0x4400 + 4 * n] = (n as f32 / 24.0).to_bits();
    }
    let strip = |u: f32, x: f32| [[x - 0.5, -0.5, u, 1.0], [x + 15.5, -0.5, u, 1.0], [x + 15.5, 31.5, u, 1.0]];
    s.draw(8, &strip(0.0, 0.0));
    s.draw(8, &strip(0.25, 16.0));
    let out = s.resolve(32, 32);
    // 0 + 2 + 4 + 6 = 12 of 24: half red. Elsewhere the coordinates show.
    assert_eq!(out[0] & 0xFF, 0x80);
    assert_eq!(out[31], 0xFF00_FF40);
}

#[test]
fn negating_a_constant_with_register_operation_negates_both() {
    // -c1.x - -r0.x, with c1.x = 0.25 and r0.x = 0.75, into every channel.
    let mut s = Scene::new(32, 32);
    s.regs[0x4404] = 0.25f32.to_bits();
    // Constant component w + 3 (x), register component 0; register 0.
    let sub = [46 << 26 | 15 << 20 | 1 << 8, 1 << 24 | 1 << 6, 1];
    s.ps = [cf(exec_end(1, 2, 0), 0), sub, mov(0, 1)].concat();
    let full = [[-0.5, -0.5, 0.75, 0.0], [31.5, -0.5, 0.75, 0.0], [31.5, 31.5, 0.75, 0.0]];
    s.draw(8, &full);
    assert!(s.resolve(32, 32).iter().all(|&v| v == 0x8080_8080));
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
