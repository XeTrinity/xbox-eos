//! Vertex and texture fetches: instruction decoding, fetch constants,
//! memory layouts and sampling.

use std::sync::OnceLock;

use crate::format::{self, Endian, half};
use crate::shader::{Env, LANES, Mask, QUAD, Reg, State, V, select};

const FETCH: usize = 0x4800;

fn bits(v: u32, at: u32, n: u32) -> u32 {
    (v >> at) & ((1 << n) - 1)
}

fn sbits(v: u32, at: u32, n: u32) -> i32 {
    ((v << (32 - at - n)) as i32) >> (32 - n)
}

/// `N` bytes of memory at a physical address, zero past the end.
pub fn bytes<const N: usize>(ram: &[u8], addr: u32) -> [u8; N] {
    let a = (addr & 0x1FFF_FFFF) as usize;
    ram.get(a..a + N).map_or([0; N], |b| b.try_into().unwrap())
}

#[derive(Debug, Clone, Copy)]
pub struct VertexFetch {
    pub(crate) src: u8,
    pub(crate) src_rel: bool,
    pub(crate) src_comp: u8,
    pub(crate) dst: u8,
    pub(crate) dst_rel: bool,
    pub(crate) dst_swiz: u32,
    pub(crate) constant: u8,
    pub(crate) round: bool,
    pub(crate) signed: bool,
    pub(crate) integer: bool,
    pub(crate) no_zero: bool,
    pub(crate) format: u8,
    pub(crate) exp: i32,
    pub(crate) stride: u32,
    pub(crate) offset: i32,
    pub mini: bool,
    pub pred: Option<bool>,
}

impl VertexFetch {
    /// `last` is the most recent full fetch, which a mini fetch continues: it
    /// reads the same vertex, even if the register with the index has changed.
    pub fn decode(w: [u32; 3], last: Option<VertexFetch>) -> VertexFetch {
        let mut v = VertexFetch {
            src: bits(w[0], 5, 6) as u8,
            src_rel: bits(w[0], 11, 1) != 0,
            src_comp: bits(w[0], 30, 2) as u8,
            dst: bits(w[0], 12, 6) as u8,
            dst_rel: bits(w[0], 18, 1) != 0,
            dst_swiz: bits(w[1], 0, 12),
            constant: (bits(w[0], 20, 5) * 3 + bits(w[0], 25, 2)) as u8,
            round: bits(w[1], 15, 1) != 0,
            signed: bits(w[1], 12, 1) != 0,
            integer: bits(w[1], 13, 1) != 0,
            no_zero: bits(w[1], 14, 1) != 0,
            format: bits(w[1], 16, 6) as u8,
            exp: sbits(w[1], 24, 6),
            stride: bits(w[2], 0, 8),
            offset: sbits(w[2], 8, 23),
            mini: bits(w[1], 30, 1) != 0,
            pred: (w[1] >> 31 != 0).then_some(w[2] >> 31 != 0),
        };
        if let (true, Some(l)) = (v.mini, last) {
            (v.constant, v.stride, v.round) = (l.constant, l.stride, l.round);
        }
        v
    }

    fn read(&self, ram: &[u8], base: u32, endian: Endian, index: f32) -> [f32; 4] {
        let index = if self.round { (index + 0.5).floor() } else { index.floor() };
        let at = (index as i64 * self.stride as i64 + self.offset as i64) * 4 + base as i64;
        let w: [u32; 4] = std::array::from_fn(|n| endian.dword(bytes(ram, (at + 4 * n as i64) as u32)));
        let int = |v: u32, at: u32, n: u32| -> f32 {
            if self.signed {
                let v = if n == 32 { v as i32 } else { sbits(v, at, n) } as f64;
                let max = ((1u64 << (n - 1)) - 1) as f64;
                let r = if self.integer {
                    v
                } else if self.no_zero {
                    (2.0 * v + 1.0) / (2.0 * max + 1.0)
                } else {
                    (v / max).max(-1.0)
                };
                r as f32
            } else {
                let v = if n == 32 { v } else { bits(v, at, n) } as f64;
                (if self.integer { v } else { v / ((1u64 << n) - 1) as f64 }) as f32
            }
        };
        let f = f32::from_bits;
        let h = |v: u32| half::to_f32(v as u16);
        match self.format {
            6 => [int(w[0], 0, 8), int(w[0], 8, 8), int(w[0], 16, 8), int(w[0], 24, 8)],
            7 => [int(w[0], 0, 10), int(w[0], 10, 10), int(w[0], 20, 10), int(w[0], 30, 2)],
            16 => [int(w[0], 0, 11), int(w[0], 11, 11), int(w[0], 22, 10), 1.0],
            17 => [int(w[0], 0, 10), int(w[0], 10, 11), int(w[0], 21, 11), 1.0],
            25 => [int(w[0], 0, 16), int(w[0], 16, 16), 0.0, 1.0],
            26 => [int(w[0], 0, 16), int(w[0], 16, 16), int(w[1], 0, 16), int(w[1], 16, 16)],
            31 => [h(w[0]), h(w[0] >> 16), 0.0, 1.0],
            32 => [h(w[0]), h(w[0] >> 16), h(w[1]), h(w[1] >> 16)],
            33 => [int(w[0], 0, 32), 0.0, 0.0, 1.0],
            34 => [int(w[0], 0, 32), int(w[1], 0, 32), 0.0, 1.0],
            35 => w.map(|v| int(v, 0, 32)),
            36 => [f(w[0]), 0.0, 0.0, 1.0],
            37 => [f(w[0]), f(w[1]), 0.0, 1.0],
            38 => w.map(f),
            57 => [f(w[0]), f(w[1]), f(w[2]), 1.0],
            _ => [0.0, 0.0, 0.0, 1.0],
        }
    }
}

/// Write a fetch result through its destination swizzle (0-3 a component,
/// 4 zero, 5 one, 7 leaves the register alone).
fn write_back(s: &mut State, dst: u8, rel: bool, swiz: u32, v: &Reg, mask: Mask) {
    for c in 0..4 {
        let value = match swiz >> (3 * c) & 7 {
            n @ 0..=3 => v[n as usize],
            4 => [0.0; LANES],
            5 => [1.0; LANES],
            _ => continue,
        };
        s.set_temp(dst, rel, c, value, mask);
    }
}

impl State {
    pub(crate) fn vertex_fetch(&mut self, v: &VertexFetch, env: &Env, mask: Mask) {
        let k = FETCH + v.constant as usize * 2;
        let (base, endian) = (env.regs[k] & !3, Endian::new(env.regs[k + 1] & 3));
        if !v.mini {
            let index = self.temp(v.src, v.src_rel)[v.src_comp as usize];
            self.vertex = select(mask, index, self.vertex);
        }
        let index = self.vertex;
        let scale = (v.exp as f32).exp2();
        let mut out: Reg = Default::default();
        for i in 0..LANES {
            if mask >> i & 1 != 0 {
                let r = v.read(env.ram, base, endian, index[i]);
                for c in 0..4 {
                    out[c][i] = r[c] * scale;
                }
            }
        }
        write_back(self, v.dst, v.dst_rel, v.dst_swiz, &out, mask);
    }

    pub(crate) fn texture_fetch(&mut self, t: &TexFetch, env: &Env, mask: Mask) {
        let src = self.temp(t.src, t.src_rel);
        let coord: [V; 3] = t.src_swiz.map(|c| src[c as usize]);
        match t.op {
            TexOp::SetLod => {
                for i in 0..LANES {
                    if mask >> i & 1 != 0 {
                        self.lod[i] = coord[0][i];
                    }
                }
                return;
            }
            TexOp::SetGradient(n) => {
                self.grad[n][..3].copy_from_slice(&coord);
                return;
            }
            _ => {}
        }
        let Some(image) = env.textures.get(t.slot as usize).and_then(|t| t.as_ref()) else { return };
        let tex = &image.texture;
        let out = match t.op {
            TexOp::Sample => {
                let grad = t.register_gradients.then_some(&self.grad);
                let lod = if t.computed_lod { tex.lod(t, &coord, grad) } else { [0.0; LANES] };
                let mut out: Reg = Default::default();
                for i in 0..LANES {
                    if mask >> i & 1 == 0 {
                        continue;
                    }
                    let extra = if t.register_lod { self.lod[i] } else { 0.0 };
                    let r = image.sample(env.ram, t, [coord[0][i], coord[1][i], coord[2][i]], lod[i] + extra + t.lod_bias);
                    for c in 0..4 {
                        out[c][i] = r[c];
                    }
                }
                out
            }
            TexOp::Lod => [tex.lod(t, &coord, None); 4],
            TexOp::Gradients => [(0, 1), (0, 2), (1, 1), (1, 2)].map(|(c, to)| {
                std::array::from_fn(|i| {
                    let first = i & !(QUAD - 1);
                    coord[c][first + to] - coord[c][first]
                })
            }),
            TexOp::Weights => {
                let size = tex.size.map(|n| n as f32);
                let frac = |c: usize| {
                    coord[c].map(|x| {
                        let x = if t.unnormalized { x } else { x * size[c] } + t.offset[c] - 0.5;
                        x - x.floor()
                    })
                };
                [frac(0), frac(1), frac(2), [0.0; LANES]]
            }
            _ => Default::default(),
        };
        write_back(self, t.dst, t.dst_rel, t.dst_swiz, &out, mask);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TexOp {
    Sample,
    Lod,
    Gradients,
    Weights,
    SetLod,
    SetGradient(usize),
    Other,
}

#[derive(Debug, Clone, Copy)]
pub struct TexFetch {
    pub(crate) op: TexOp,
    pub(crate) src: u8,
    pub(crate) src_rel: bool,
    pub(crate) src_swiz: [u8; 3],
    pub(crate) dst: u8,
    pub(crate) dst_rel: bool,
    pub(crate) dst_swiz: u32,
    pub slot: u8,
    pub(crate) unnormalized: bool,
    /// Filters: 0 nearest, 1 linear, 2 base level only, 3 as the constant.
    pub(crate) mag: u8,
    pub(crate) min: u8,
    pub(crate) mip: u8,
    pub(crate) computed_lod: bool,
    pub(crate) register_lod: bool,
    pub(crate) register_gradients: bool,
    pub(crate) lod_bias: f32,
    pub(crate) offset: [f32; 3],
    pub pred: Option<bool>,
}

impl TexFetch {
    pub fn decode(w: [u32; 3]) -> TexFetch {
        let swiz = bits(w[0], 26, 6);
        TexFetch {
            op: match bits(w[0], 0, 5) {
                1 => TexOp::Sample,
                17 => TexOp::Lod,
                18 => TexOp::Gradients,
                19 => TexOp::Weights,
                24 => TexOp::SetLod,
                25 => TexOp::SetGradient(0),
                26 => TexOp::SetGradient(1),
                _ => TexOp::Other,
            },
            src: bits(w[0], 5, 6) as u8,
            src_rel: bits(w[0], 11, 1) != 0,
            src_swiz: [0, 2, 4].map(|n| (swiz >> n & 3) as u8),
            dst: bits(w[0], 12, 6) as u8,
            dst_rel: bits(w[0], 18, 1) != 0,
            dst_swiz: bits(w[1], 0, 12),
            slot: bits(w[0], 20, 5) as u8,
            unnormalized: bits(w[0], 25, 1) != 0,
            mag: bits(w[1], 12, 2) as u8,
            min: bits(w[1], 14, 2) as u8,
            mip: bits(w[1], 16, 2) as u8,
            computed_lod: bits(w[1], 28, 1) != 0,
            register_lod: bits(w[1], 29, 1) != 0,
            register_gradients: w[2] & 1 != 0,
            lod_bias: sbits(w[2], 2, 7) as f32 / 16.0,
            offset: [16, 21, 26].map(|at| sbits(w[2], at, 5) as f32 * 0.5),
            pred: (w[1] >> 31 != 0).then_some(w[2] >> 31 != 0),
        }
    }
}

/// Byte offset of a block in a tiled 2D surface. `pitch` is in blocks and
/// `log2` is the log2 of the block size in bytes.
pub fn tiled_2d(x: u32, y: u32, pitch: u32, log2: u32) -> u32 {
    let pitch = pitch.next_multiple_of(32);
    let outer = ((x >> 5) + (y >> 5) * (pitch >> 5)) << (log2 + 7);
    let inner = ((x & 7) + ((y & 0xE) << 2)) << log2;
    let at = outer + ((inner & !15) << 1) + (inner & 15) + ((y & 1) << 4);
    let bank = (((y & 8) >> 2) + (x >> 3)) & 3;
    ((at & !0x1FF) << 3) + ((y & 16) << 7) + ((at & 0x1C0) << 2) + (bank << 6) + (at & 0x3F)
}

/// [`tiled_2d`] within the first 32x32 blocks, by row. Whole groups of that
/// size follow each other in memory.
fn tile_offsets(log2: u32) -> &'static [u32; 1024] {
    static OFFSETS: [OnceLock<[u32; 1024]>; 5] = [const { OnceLock::new() }; 5];
    OFFSETS[log2 as usize].get_or_init(|| std::array::from_fn(|n| tiled_2d(n as u32 & 31, n as u32 >> 5, 32, log2)))
}

/// The same for a tiled volume.
pub fn tiled_3d(x: u32, y: u32, z: u32, pitch: u32, height: u32, log2: u32) -> u32 {
    let (pitch, height) = (pitch.next_multiple_of(32), height.next_multiple_of(32));
    let row = ((y >> 4) + (z >> 2) * (height >> 4)) * (pitch >> 5);
    let outer = (((x >> 5) + row) << (log2 + 6) & 0xFFF_FFFF) << 1;
    let inner = ((x & 7) + ((y & 6) << 2)) << (log2 + 6) >> 6;
    let bank = ((y >> 3) + (z >> 2)) & 1;
    let pipe = bank + ((((x >> 3) + (bank << 1)) & 3) << 1);
    let at = ((outer + (inner & !15)) << 1) + (inner & 15) + ((z & 3) << (log2 + 6)) + ((y & 1) << 4);
    let mut out = (pipe & 1) << 3;
    out += at >> 6 & 7;
    out <<= 3;
    out += pipe & !1;
    out <<= 2;
    out += at & !0x1FF;
    out <<= 3;
    out + (at & 63)
}

/// Base address, pitch and height in blocks, position in a packed tail.
pub(crate) type Place = (u32, u32, u32, (u32, u32));

/// A decoded texture fetch constant.
#[derive(Debug, Clone)]
pub struct Texture {
    pub format: u8,
    pub(crate) endian: Endian,
    pub(crate) tiled: bool,
    pub(crate) pitch: u32,
    pub(crate) base: u32,
    pub(crate) mips: u32,
    pub(crate) packed: bool,
    pub size: [u32; 3],
    /// 0 1D, 1 2D (or an array of them), 2 3D, 3 cube.
    pub(crate) dimension: u8,
    pub(crate) signs: [u8; 4],
    pub(crate) integer: bool,
    pub(crate) no_zero: bool,
    pub(crate) swizzle: u32,
    pub(crate) scale: f32,
    pub(crate) clamp: [u8; 3],
    pub(crate) mag: u8,
    pub(crate) min: u8,
    pub(crate) mip: u8,
    pub(crate) mip_range: (u32, u32),
    pub(crate) lod_bias: f32,
    pub(crate) border: [f32; 4],
    pub(crate) block: format::Block,
}

impl Texture {
    /// None when the constant does not describe a texture.
    pub fn new(w: &[u32]) -> Option<Texture> {
        if w[0] & 3 != 2 {
            return None;
        }
        let dimension = bits(w[5], 9, 2) as u8;
        let size = match dimension {
            0 => [bits(w[2], 0, 24) + 1, 1, 1],
            2 => [bits(w[2], 0, 11) + 1, bits(w[2], 11, 11) + 1, bits(w[2], 22, 10) + 1],
            _ => [bits(w[2], 0, 13) + 1, bits(w[2], 13, 13) + 1, bits(w[2], 26, 6) + 1],
        };
        let format = bits(w[1], 0, 6) as u8;
        Some(Texture {
            format,
            endian: Endian::new(bits(w[1], 6, 2)),
            tiled: w[0] >> 31 != 0,
            pitch: bits(w[0], 22, 9) * 32,
            base: w[1] & 0xFFFF_F000,
            mips: w[5] & 0xFFFF_F000,
            packed: bits(w[5], 11, 1) != 0,
            size,
            dimension,
            signs: [2, 4, 6, 8].map(|at| bits(w[0], at, 2) as u8),
            integer: w[3] & 1 != 0,
            no_zero: bits(w[0], 19, 1) != 0,
            swizzle: bits(w[3], 1, 12),
            scale: (sbits(w[3], 13, 6) as f32).exp2(),
            clamp: [10, 13, 16].map(|at| bits(w[0], at, 3) as u8),
            mag: bits(w[3], 19, 2) as u8,
            min: bits(w[3], 21, 2) as u8,
            mip: bits(w[3], 23, 2) as u8,
            mip_range: (bits(w[4], 2, 4), bits(w[4], 6, 4)),
            lod_bias: sbits(w[4], 12, 10) as f32 / 32.0,
            border: if w[5] & 3 == 1 { [1.0, 1.0, 1.0, 1.0] } else { [0.0; 4] },
            block: format::block(format),
        })
    }

    pub(crate) fn extent(&self, level: u32) -> [u32; 3] {
        let depth = if self.dimension == 2 { (self.size[2] >> level).max(1) } else { self.size[2] };
        [(self.size[0] >> level).max(1), (self.size[1] >> level).max(1), depth]
    }

    /// Level of detail from the differences across a pixel quad.
    fn lod(&self, t: &TexFetch, coord: &[V; 3], grad: Option<&[Reg; 2]>) -> V {
        let dims = match self.dimension {
            0 => 1,
            2 => 3,
            _ => 2,
        };
        let mut lod = [0.0; LANES];
        for (i, l) in lod.iter_mut().enumerate() {
            let mut len = [0f32; 2];
            for c in 0..dims {
                let scale = if t.unnormalized { 1.0 } else { self.size[c] as f32 };
                let (h, v) = match grad {
                    Some(g) => (g[0][c][i], g[1][c][i]),
                    None => {
                        let first = i & !(QUAD - 1);
                        (coord[c][first + 1] - coord[c][first], coord[c][first + 2] - coord[c][first])
                    }
                };
                len[0] += (h * scale).powi(2);
                len[1] += (v * scale).powi(2);
            }
            *l = 0.5 * len[0].max(len[1]).max(1e-20).log2();
        }
        lod
    }

    /// Where a level's texels are: base address, pitch and height in
    /// blocks, and the position inside a packed mip tail.
    pub(crate) fn level(&self, level: u32) -> Place {
        let b = &self.block;
        let slices = if self.dimension == 3 { 6 } else { self.size[2] };
        let blocks = |l: u32| {
            if l == 0 {
                let pitch = if self.pitch == 0 { self.size[0].next_multiple_of(32) } else { self.pitch };
                return (pitch.div_ceil(b.w), self.size[1].div_ceil(b.h));
            }
            let d = |n: u32| (n.next_power_of_two() >> l).max(1);
            (d(self.size[0]).div_ceil(b.w), d(self.size[1]).div_ceil(b.h))
        };
        // Rows that are not tiled take 256 bytes or a multiple, unless the constant says how
        // long they are, which it only does for the first level. The films of Call of Duty:
        // Black Ops II have rows of 1920 bytes, and Xenia describes the same rule.
        let aligned = |(p, h): (u32, u32), stated: bool| {
            let row = if self.tiled || stated { 32 } else { (256 / b.bytes).max(32) };
            (p.next_multiple_of(row), h.next_multiple_of(32))
        };
        if level == 0 {
            let (p, h) = aligned(blocks(0), self.pitch != 0);
            return (self.base, p, h, self.tail(0));
        }
        let log = |n: u32| n.next_power_of_two().trailing_zeros();
        let small = log(self.size[0]).min(log(self.size[1]));
        let first = small.saturating_sub(4);
        let stored = if self.packed { level.min(first.max(1)) } else { level };
        let mut at = self.mips;
        for l in 1..stored {
            let (p, h) = aligned(blocks(l), false);
            let depth = if self.dimension == 2 { (self.size[2] >> l).max(1).next_multiple_of(4) } else { 1 };
            let slice = (p * h * depth * b.bytes).next_multiple_of(4096);
            at += slice * if self.dimension == 2 { 1 } else { slices };
        }
        let (p, h) = aligned(blocks(stored), false);
        (at, p, h, self.tail(level))
    }

    /// Texel position of a level inside the packed mip tail.
    fn tail(&self, level: u32) -> (u32, u32) {
        let log = |n: u32| n.next_power_of_two().trailing_zeros();
        let (w, h) = (log(self.size[0]), log(self.size[1]));
        let first = w.min(h).saturating_sub(4);
        if !self.packed || w.min(h) > 4 + level {
            return (0, 0);
        }
        let n = level - first;
        let wide = w > h;
        let off = if n < 3 { 16 >> n } else { (1 << (w.max(h) - first)) >> (n - 2) };
        // The first three stack across the short side, the rest continue
        // along the long side.
        if wide == (n < 3) { (0, off) } else { (off, 0) }
    }

    /// Decode the 32x32 texels from `x0`, `y0` (the part of them inside
    /// `size`).
    fn decode(&self, ram: &[u8], place: &Place, (x0, y0, z): (u32, u32, u32), size: [u32; 3], out: &mut Tile) {
        let (base, pitch, height, tail) = *place;
        let b = &self.block;
        let log2 = b.bytes.trailing_zeros();
        let n = b.bytes as usize;
        let row = pitch * b.bytes;
        let slice = z * self.slice(place);
        let inner = tile_offsets(log2);
        // Texel positions in memory: a packed tail may start inside a block.
        let (left, top) = (x0 + tail.0, y0 + tail.1);
        let (right, bottom) = (left + TILE.min(size[0] - x0), top + TILE.min(size[1] - y0));
        let mut texels = [[0.0; 4]; 16];
        let last = format::components(self.format) - 1;
        for by in top / b.h..bottom.div_ceil(b.h) {
            for bx in left / b.w..right.div_ceil(b.w) {
                let at = if !self.tiled {
                    by * row + bx * b.bytes + slice
                } else if self.dimension == 2 {
                    tiled_3d(bx, by, z, pitch, height, log2)
                } else if log2 < 2 {
                    // Tiles share their 4 KB with their neighbours.
                    tiled_2d(bx, by, pitch, log2) + slice
                } else {
                    let outer = ((bx >> 5) + (by >> 5) * (pitch >> 5)) << (log2 + 10);
                    outer + inner[((by & 31) << 5 | bx & 31) as usize] + slice
                };
                let mut raw = [0; 16];
                let a = (base.wrapping_add(at) & 0x1FFF_FFFF) as usize;
                // The swap covers the whole dword a small texel lies in.
                let len = n.max(4);
                let start = if n < 4 { a & !3 } else { a };
                if let Some(src) = ram.get(start..start + len) {
                    raw[..len].copy_from_slice(src);
                }
                self.endian.apply(&mut raw[..len]);
                raw.copy_within(a - start..len, 0);
                format::decode(self.format, &raw, &mut texels);
                for y in (by * b.h).max(top)..(by * b.h + b.h).min(bottom) {
                    for x in (bx * b.w).max(left)..(bx * b.w + b.w).min(right) {
                        let texel = texels[(y % b.h * b.w + x % b.w) as usize];
                        let texel = std::array::from_fn(|c| texel[c.min(last)]);
                        out[((y - top) * TILE + x - left) as usize] = self.convert(texel);
                    }
                }
            }
        }
    }

    /// Apply a sampler clamp mode to an integer texel coordinate.
    fn wrap(mode: u8, v: i32, n: i32) -> Option<u32> {
        if (0..n).contains(&v) {
            return Some(v as u32);
        }
        let v = match mode {
            0 => v.rem_euclid(n),
            1 => {
                let m = v.rem_euclid(2 * n);
                if m < n { m } else { 2 * n - 1 - m }
            }
            3 | 5 => (if v < 0 { -1 - v } else { v }).min(n - 1),
            6 if v < 0 || v >= n => return None,
            7 => {
                let m = if v < 0 { -1 - v } else { v };
                if m >= n {
                    return None;
                }
                m
            }
            _ => v.clamp(0, n - 1),
        };
        Some(v as u32)
    }

    /// Apply the per-component sign modes to a decoded texel.
    fn convert(&self, v: [f32; 4]) -> [f32; 4] {
        if self.signs == [0; 4] && !self.integer {
            return v;
        }
        let widths = format::texture_widths(self.format);
        std::array::from_fn(|c| {
            let n = widths[c];
            if n == 0 {
                return v[c];
            }
            let max = ((1u64 << n) - 1) as f32;
            let raw = v[c] * max;
            match self.signs[c] {
                1 => {
                    let half = ((1u64 << (n - 1)) - 1) as f32;
                    let s = if raw > half { raw - max - 1.0 } else { raw };
                    if self.integer {
                        s
                    } else if self.no_zero {
                        (2.0 * s + 1.0) / max
                    } else {
                        (s / half).max(-1.0)
                    }
                }
                2 => 2.0 * v[c] - 1.0,
                3 => format::from_gamma(v[c]),
                _ => {
                    if self.integer {
                        raw
                    } else {
                        v[c]
                    }
                }
            }
        })
    }

    /// Mip levels a sampler can reach.
    pub(crate) fn levels(&self) -> u32 {
        if self.mip_range.1 == 0 || self.mips == 0 { 1 } else { self.size[0].max(self.size[1]).ilog2().min(self.mip_range.1) + 1 }
    }

    /// Bytes from one slice of a level to the next. Those of a volume have no
    /// gaps between them, which comes from Xenia's texture layout.
    pub(crate) fn slice(&self, &(_, pitch, height, _): &Place) -> u32 {
        let size = pitch * height * self.block.bytes;
        if self.dimension == 2 && !self.tiled { size } else { size.next_multiple_of(4096) }
    }

    /// Bytes from a level's base address to its end.
    pub(crate) fn span(&self, place: &Place) -> usize {
        let slices = match (self.tiled, self.dimension) {
            (_, 3) => 6,
            (true, 2) => self.size[2].next_multiple_of(4),
            _ => self.size[2],
        };
        self.slice(place) as usize * slices as usize
    }
}

const TILE: u32 = 32;
type Tile = [[f32; 4]; (TILE * TILE) as usize];

/// One mip level, decoded in 32x32 tiles as they are first sampled.
struct Level {
    place: Place,
    size: [u32; 3],
    /// Tiles across and down.
    across: u32,
    down: u32,
    tiles: Box<[OnceLock<Box<Tile>>]>,
}

/// A texture with the texels decoded so far. Only good while the memory
/// behind it stays the same.
pub struct Image {
    pub texture: Texture,
    levels: Vec<Level>,
}

impl Image {
    pub fn new(texture: Texture) -> Image {
        let levels = (0..texture.levels())
            .map(|n| {
                let size = texture.extent(n);
                let (across, down) = (size[0].div_ceil(TILE), size[1].div_ceil(TILE));
                let slices = if texture.dimension == 3 { 6 } else { size[2] };
                let tiles = (0..across * down * slices).map(|_| OnceLock::new()).collect();
                Level { place: texture.level(n), size, across, down, tiles }
            })
            .collect();
        Image { texture, levels }
    }

    pub fn texels(&self) -> usize {
        self.levels.iter().map(|l| l.tiles.len() * (TILE * TILE) as usize).sum()
    }

    /// Hash of the memory the texture is made of.
    pub fn source(&self, ram: &[u8]) -> u64 {
        const K: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut h = [1u64, 2, 3, 4];
        for l in &self.levels {
            let at = (l.place.0 & 0x1FFF_FFFF) as usize;
            let end = (at + self.texture.span(&l.place)).min(ram.len());
            for block in ram.get(at..end).unwrap_or(&[]).as_chunks::<32>().0 {
                for (h, w) in h.iter_mut().zip(block.as_chunks::<8>().0) {
                    *h = (*h ^ u64::from_ne_bytes(*w)).wrapping_mul(K).rotate_left(29);
                }
            }
        }
        h.iter().fold(0, |a, &b| (a ^ b).wrapping_mul(K).rotate_left(31))
    }

    /// The tile a texel is in.
    fn tile<'a>(&self, ram: &[u8], l: &'a Level, x: u32, y: u32, z: u32) -> &'a Tile {
        let tile = &l.tiles[((z * l.down + y / TILE) * l.across + x / TILE) as usize];
        tile.get_or_init(|| {
            let mut t: Box<Tile> = Box::new([[0.0; 4]; (TILE * TILE) as usize]);
            self.texture.decode(ram, &l.place, (x & !(TILE - 1), y & !(TILE - 1), z), l.size, &mut t);
            t
        })
    }

    fn sample_level(&self, ram: &[u8], t: &TexFetch, coord: [f32; 3], level: u32, linear: bool) -> [f32; 4] {
        let tex = &self.texture;
        let l = &self.levels[level as usize];
        let ext = l.size;
        let shrink = if t.unnormalized { 1.0 / (1u32 << level) as f32 } else { 1.0 };
        let planes = match tex.dimension {
            0 => 1,
            2 => 3,
            _ => 2,
        };
        // The nearer and farther texel on each axis, and their weights.
        let mut at = [[Some(0u32); 2]; 3];
        let mut weight = [[1.0f32, 0.0]; 3];
        for c in 0..planes {
            let mut v = coord[c];
            if tex.dimension == 3 {
                // Cube coordinates arrive in 1..2.
                v -= 1.0;
            }
            let v = if t.unnormalized { v * shrink } else { v * ext[c] as f32 } + t.offset[c];
            let v = if linear { v - 0.5 } else { v };
            let f = v.floor();
            let mode = if tex.dimension == 3 { 2 } else { tex.clamp[c] };
            let n = ext[c] as i32;
            at[c][0] = Texture::wrap(mode, f as i32, n);
            if linear {
                at[c][1] = Texture::wrap(mode, (f as i32).saturating_add(1), n);
                weight[c] = [1.0 - (v - f), v - f];
            }
        }
        if planes == 2 {
            let z = if t.unnormalized || tex.dimension == 3 { coord[2] } else { coord[2] * ext[2] as f32 };
            let last = if tex.dimension == 3 { 5 } else { ext[2] as i32 - 1 };
            let z = if tex.dimension == 1 && ext[2] == 1 { 0 } else { (z + 0.5).floor() as i32 }.clamp(0, last);
            at[2][0] = Some(z as u32);
        }
        let mut out = [0.0; 4];
        // Most texels are in the same tile as the one before.
        let mut near: Option<([u32; 3], &Tile)> = None;
        for n in 0..1usize << planes {
            let far = [n & 1, n >> 1 & 1, n >> 2];
            let w = weight[0][far[0]] * weight[1][far[1]] * weight[2][far[2]];
            if w == 0.0 {
                continue;
            }
            let v = match (at[0][far[0]], at[1][far[1]], at[2][far[2]]) {
                (Some(x), Some(y), Some(z)) => {
                    let place = [x / TILE, y / TILE, z];
                    let tile = match near {
                        Some((p, tile)) if p == place => tile,
                        _ => self.tile(ram, l, x, y, z),
                    };
                    near = Some((place, tile));
                    tile[(y % TILE * TILE + x % TILE) as usize]
                }
                _ => tex.border,
            };
            for c in 0..4 {
                out[c] += v[c] * w;
            }
        }
        out
    }

    fn sample(&self, ram: &[u8], t: &TexFetch, coord: [f32; 3], lod: f32) -> [f32; 4] {
        let tex = &self.texture;
        let pick = |a: u8, b: u8| if a == 3 { b } else { a };
        let lod = lod + tex.lod_bias;
        let filter = if lod > 0.0 { pick(t.min, tex.min) } else { pick(t.mag, tex.mag) };
        let mip = pick(t.mip, tex.mip);
        let last = self.levels.len() as u32 - 1;
        let texel = if mip == 2 || last == 0 {
            self.sample_level(ram, t, coord, 0, filter == 1)
        } else {
            let lod = lod.clamp(tex.mip_range.0.min(last) as f32, last as f32);
            if mip == 0 {
                self.sample_level(ram, t, coord, (lod + 0.5) as u32, filter == 1)
            } else {
                let (lo, f) = (lod as u32, lod.fract());
                let a = self.sample_level(ram, t, coord, lo, filter == 1);
                if f == 0.0 {
                    a
                } else {
                    let b = self.sample_level(ram, t, coord, (lo + 1).min(last), filter == 1);
                    std::array::from_fn(|c| a[c] + (b[c] - a[c]) * f)
                }
            }
        };
        std::array::from_fn(|c| match tex.swizzle >> (3 * c) & 7 {
            n @ 0..=3 => texel[n as usize] * tex.scale,
            5 => 1.0,
            _ => 0.0,
        })
    }
}
