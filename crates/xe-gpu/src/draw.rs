//! Draw calls: vertex assembly, clipping, rasterization, the output merger
//! and resolves from embedded DRAM to memory.

use std::collections::HashMap;

use crate::edram::{Edram, Surface};
use crate::fetch::{Texture, tiled_2d, tiled_3d};
use crate::format::{self, Endian, target};
use crate::shader::{Env, Kind, LANES, Shader, State, export};

mod reg {
    pub const SCREEN_SCISSOR_TL: usize = 0x200E;
    pub const SCREEN_SCISSOR_BR: usize = 0x200F;
    pub const SURFACE_INFO: usize = 0x2000;
    pub const COLOR_INFO: [usize; 4] = [0x2001, 0x2003, 0x2004, 0x2005];
    pub const DEPTH_INFO: usize = 0x2002;
    pub const WINDOW_OFFSET: usize = 0x2080;
    pub const WINDOW_SCISSOR_TL: usize = 0x2081;
    pub const WINDOW_SCISSOR_BR: usize = 0x2082;
    pub const INDX_OFFSET: usize = 0x2102;
    pub const RESET_INDX: usize = 0x2103;
    pub const COLOR_MASK: usize = 0x2104;
    pub const BLEND_RED: usize = 0x2105;
    pub const STENCIL_BACK: usize = 0x210C;
    pub const STENCIL: usize = 0x210D;
    pub const ALPHA_REF: usize = 0x210E;
    pub const VPORT: usize = 0x210F;
    pub const PROGRAM_CNTL: usize = 0x2180;
    pub const CONTEXT_MISC: usize = 0x2181;
    pub const INTERPOLATOR_CNTL: usize = 0x2182;
    pub const DEPTHCONTROL: usize = 0x2200;
    pub const BLENDCONTROL: [usize; 4] = [0x2201, 0x2209, 0x220A, 0x220B];
    pub const COLORCONTROL: usize = 0x2202;
    pub const CLIP_CNTL: usize = 0x2204;
    pub const SC_MODE_CNTL: usize = 0x2205;
    pub const VTE_CNTL: usize = 0x2206;
    pub const MODECONTROL: usize = 0x2208;
    pub const POINT_SIZE: usize = 0x2280;
    pub const LINE_CNTL: usize = 0x2282;
    pub const VTX_CNTL: usize = 0x2302;
    pub const COPY_CONTROL: usize = 0x2318;
    pub const COPY_DEST_BASE: usize = 0x2319;
    pub const COPY_DEST_PITCH: usize = 0x231A;
    pub const COPY_DEST_INFO: usize = 0x231B;
    pub const DEPTH_CLEAR: usize = 0x231D;
    pub const COLOR_CLEAR: usize = 0x231E;
    pub const COLOR_CLEAR_LO: usize = 0x231F;
    pub const FETCH: usize = 0x4800;
}

fn bits(v: u32, at: u32, n: u32) -> u32 {
    (v >> at) & ((1 << n) - 1)
}

fn sbits(v: u32, at: u32, n: u32) -> i32 {
    ((v << (32 - at - n)) as i32) >> (32 - n)
}

/// Where a draw's vertex indices come from.
#[derive(Debug, Clone)]
pub enum Indices {
    Auto(u32),
    List(Vec<u32>),
}

const INTERPS: usize = 16;

#[derive(Debug, Clone, Copy)]
struct Vertex {
    /// Clip space, or window space with 1 in w when there is no transform.
    pos: [f32; 4],
    v: [[f32; 4]; INTERPS],
    size: f32,
}

impl Vertex {
    fn mix(&self, o: &Vertex, t: f32) -> Vertex {
        let m = |a: f32, b: f32| a + (b - a) * t;
        Vertex {
            pos: std::array::from_fn(|c| m(self.pos[c], o.pos[c])),
            v: std::array::from_fn(|n| std::array::from_fn(|c| m(self.v[n][c], o.v[n][c]))),
            size: m(self.size, o.size),
        }
    }
}

/// A vertex in window space.
#[derive(Debug, Clone, Copy)]
struct Screen {
    x: f64,
    y: f64,
    z: f32,
    rhw: f32,
    v: [[f32; 4]; INTERPS],
}

struct Triangle {
    v: [Screen; 3],
    back: bool,
    /// Position inside a point sprite rather than interpolated values.
    sprite: bool,
}

#[derive(Default)]
pub struct Renderer {
    pub edram: Edram,
    shaders: HashMap<(bool, Vec<u32>), std::sync::Arc<Shader>>,
    /// Hash of every pixel resolves read since it was last cleared.
    pub hash: u64,
    /// Things games asked for that are not implemented, each once.
    pub notes: Vec<String>,
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Renderer({} shaders)", self.shaders.len())
    }
}

/// Rendering state decoded from the register file for one draw.
struct Setup<'a> {
    env: Env<'a>,
    ps: Option<&'a Shader>,
    interps: usize,
    flat: u32,
    param_gen: Option<usize>,
    /// Inclusive-exclusive pixel bounds.
    clip: [i32; 4],
    /// log2 samples in x and y.
    msaa: (u32, u32),
    depth: Option<Depth>,
    colors: [Option<Color>; 4],
    alpha_test: Option<(u32, f32)>,
    alpha_to_mask: bool,
}

#[derive(Clone, Copy)]
struct Color {
    surface: Surface,
    format: u32,
    /// Mask of stored bits the draw may change.
    keep: u64,
    write: bool,
    blend: u32,
    constant: [f32; 4],
    scale: f32,
}

#[derive(Clone, Copy)]
struct Depth {
    surface: Surface,
    float: bool,
    control: u32,
    front: u32,
    back: u32,
}

/// Comparison functions shared by depth, stencil and alpha tests.
fn compare<T: PartialOrd>(func: u32, a: T, b: T) -> bool {
    func & 1 != 0 && a < b || func & 2 != 0 && a == b || func & 4 != 0 && a > b
}

impl Renderer {
    fn note(&mut self, s: String) {
        if !self.notes.contains(&s) && self.notes.len() < 200 {
            self.notes.push(s);
        }
    }

    fn shader(&mut self, kind: Kind, words: &[u32]) -> std::sync::Arc<Shader> {
        let key = (kind == Kind::Vertex, words.to_vec());
        if let Some(s) = self.shaders.get(&key) {
            return s.clone();
        }
        let s = std::sync::Arc::new(Shader::new(kind, words));
        for u in &s.unsupported {
            self.note(format!("shader: {u}"));
        }
        self.shaders.insert(key, s.clone());
        s
    }

    /// Carry out one draw. `code` holds the vertex and pixel microcode.
    pub fn draw(&mut self, regs: &[u32], code: &[Vec<u32>; 2], prim: u32, indices: Indices, ram: &mut [u8]) {
        let mode = regs[reg::MODECONTROL] & 7;
        if !(4..=6).contains(&mode) {
            return;
        }
        let vs = self.shader(Kind::Vertex, &code[0]);
        let ps = self.shader(Kind::Pixel, &code[1]);
        let textures = |used: Vec<u8>| -> Vec<Option<Texture>> {
            let mut t: Vec<Option<Texture>> = vec![None; 32];
            for n in used {
                let at = reg::FETCH + 6 * n as usize;
                t[n as usize] = Texture::new(&regs[at..at + 6]);
            }
            t
        };
        let color_only = mode == 4;
        let wants_pixels = mode == 6 || self.writes(regs, color_only);
        if !wants_pixels {
            return;
        }
        let vtex = textures(vs.textures().collect());
        let list = match indices {
            Indices::Auto(n) => (0..n).collect(),
            Indices::List(l) => l,
        };
        let reset = (regs[reg::SC_MODE_CNTL] >> 21 & 1 != 0).then_some(regs[reg::RESET_INDX]);
        let interps = bits(regs[reg::PROGRAM_CNTL], 20, 4) as usize + 1;
        let verts = {
            let env = Env { regs, ram, textures: &vtex };
            shade_vertices(&vs, &env, &list, reset)
        };
        let window = Window::new(regs);
        if mode == 6 {
            self.resolve(regs, &window, &verts, ram);
            return;
        }
        let Some(prims) = assemble(prim, &list, reset) else {
            self.note(format!("primitive type {prim}"));
            return;
        };
        let ptex = textures(ps.textures().collect());
        let scissor = scissor(regs);
        let msaa = msaa(regs);
        let mut s = Setup {
            env: Env { regs, ram, textures: &ptex },
            ps: Some(&ps),
            interps,
            flat: !regs[reg::INTERPOLATOR_CNTL] & 0xFFFF,
            param_gen: (regs[reg::PROGRAM_CNTL] >> 18 & 1 != 0).then_some(bits(regs[reg::CONTEXT_MISC], 8, 8) as usize & 63),
            clip: scissor,
            msaa,
            depth: depth_state(regs, msaa),
            colors: [None; 4],
            alpha_test: None,
            alpha_to_mask: false,
        };
        if color_only {
            s.colors = std::array::from_fn(|n| color_state(regs, n, msaa, ps.exports));
            let cc = regs[reg::COLORCONTROL];
            s.alpha_test = (cc & 8 != 0 && cc & 7 != 7).then_some((cc & 7, f32::from_bits(regs[reg::ALPHA_REF])));
            s.alpha_to_mask = cc & 16 != 0;
        } else {
            s.ps = None;
        }
        let tris = window.triangles(regs, prim, &prims, &verts);
        self.raster(&s, &tris);
    }

    /// Can this draw change anything in embedded DRAM?
    fn writes(&self, regs: &[u32], color: bool) -> bool {
        color && regs[reg::COLOR_MASK] & 0xFFFF != 0 || regs[reg::DEPTHCONTROL] & 3 != 0
    }

    fn raster(&self, s: &Setup, tris: &[Triangle]) {
        let (mut top, mut bottom, mut area) = (i32::MAX, i32::MIN, 0i64);
        for t in tris {
            if let Some(b) = bounds(&t.v, &s.clip) {
                top = top.min(b[1]);
                bottom = bottom.max(b[3]);
                area += (b[2] - b[0]) as i64 * (b[3] - b[1]) as i64;
            }
        }
        if top >= bottom {
            return;
        }
        let band = |lo: i32, hi: i32| {
            let mut state = Box::new(State::default());
            for t in tris {
                self.triangle(s, t, lo, hi, &mut state);
            }
        };
        // Rows of 16 samples never share an EDRAM tile, so bands that are
        // multiples of that can run at the same time.
        let rows = (bottom - (top & !15) + 15) / 16;
        let threads = if area < 20_000 { 1 } else { std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, 16) as i32 };
        if threads == 1 || rows == 1 {
            band(top, bottom);
            return;
        }
        let next = std::sync::atomic::AtomicI32::new(0);
        std::thread::scope(|scope| {
            for _ in 0..threads.min(rows) {
                scope.spawn(|| {
                    loop {
                        let n = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        if n >= rows {
                            break;
                        }
                        let lo = (top & !15) + 16 * n;
                        band(lo.max(top), (lo + 16).min(bottom));
                    }
                });
            }
        });
    }

    /// Rasterize one triangle within rows `lo..hi`.
    fn triangle(&self, s: &Setup, t: &Triangle, lo: i32, hi: i32, state: &mut State) {
        let Some(mut b) = bounds(&t.v, &s.clip) else { return };
        b[1] = b[1].max(lo);
        b[3] = b[3].min(hi);
        if b[1] >= b[3] {
            return;
        }
        // Positions snap to 1/256 pixel; the arithmetic after that is exact.
        const ONE: i64 = 256;
        let p = t.v.map(|v| ((v.x * ONE as f64).round() as i64, (v.y * ONE as f64).round() as i64));
        let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
        if area == 0 {
            return;
        }
        let sign = area.signum();
        // Edge n is opposite vertex n: value = a*x + b*y + c, positive inside.
        let edges: [(i64, i64, i64, i64); 3] = std::array::from_fn(|n| {
            let (q, r) = (p[(n + 1) % 3], p[(n + 2) % 3]);
            let (dx, dy) = ((r.0 - q.0) * sign, (r.1 - q.1) * sign);
            // Top edges and left edges own the samples that fall on them.
            let owns = dy < 0 || dy == 0 && dx > 0;
            (-dy, dx, dy * q.0 - dx * q.1, if owns { 0 } else { 1 })
        });
        let samples = 1usize << (s.msaa.0 + s.msaa.1);
        let at = |n: usize| -> (i64, i64) {
            let (x, y) = (n as i64 & ((1 << s.msaa.0) - 1), n as i64 >> s.msaa.0);
            let off = |i: i64, log: u32| if log == 0 { 0 } else { (2 * i - 1) * ONE / 4 };
            (off(x, s.msaa.0), off(y, s.msaa.1))
        };
        let inv = 1.0 / area.abs() as f64;
        for qy in (b[1] & !1..b[3]).step_by(2) {
            for qx in (b[0] & !1..b[2]).step_by(2) {
                // Coverage: four bits of samples per pixel of the quad.
                let mut cover = [0u8; LANES];
                let mut any = 0;
                for (i, c) in cover.iter_mut().enumerate() {
                    let (x, y) = (qx + (i as i32 & 1), qy + (i as i32 >> 1));
                    if x < b[0] || x >= b[2] || y < b[1] || y >= b[3] {
                        continue;
                    }
                    for n in 0..samples {
                        let (ox, oy) = at(n);
                        let (px, py) = (x as i64 * ONE + ox, y as i64 * ONE + oy);
                        if edges.iter().all(|e| e.0 * px + e.1 * py + e.2 >= e.3) {
                            *c |= 1 << n;
                        }
                    }
                    any |= *c;
                }
                if any == 0 {
                    continue;
                }
                let weights = |x: f64, y: f64| -> [f64; 3] {
                    std::array::from_fn(|n| {
                        let e = edges[n];
                        (e.0 as f64 * x * ONE as f64 + e.1 as f64 * y * ONE as f64 + e.2 as f64) * inv
                    })
                };
                let z_at = |x: f64, y: f64| {
                    let w = weights(x, y);
                    (t.v[0].z as f64 * w[0] + t.v[1].z as f64 * w[1] + t.v[2].z as f64 * w[2]) as f32
                };
                let mut z = [[0f32; 4]; LANES];
                for i in 0..LANES {
                    for (n, z) in z[i].iter_mut().enumerate().take(samples) {
                        let (ox, oy) = at(n);
                        let x = (qx + (i as i32 & 1)) as f64 + ox as f64 / ONE as f64;
                        let y = (qy + (i as i32 >> 1)) as f64 + oy as f64 / ONE as f64;
                        *z = z_at(x, y);
                    }
                }
                self.quad(s, t, qx, qy, &mut cover, &mut z, weights, state);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn quad(
        &self,
        s: &Setup,
        t: &Triangle,
        qx: i32,
        qy: i32,
        cover: &mut [u8; LANES],
        z: &mut [[f32; 4]; LANES],
        weights: impl Fn(f64, f64) -> [f64; 3],
        state: &mut State,
    ) {
        if let Some(ps) = s.ps {
            for i in 0..LANES {
                let (x, y) = (qx + (i as i32 & 1), qy + (i as i32 >> 1));
                let w = weights(x as f64, y as f64);
                let persp: [f32; 3] = std::array::from_fn(|n| w[n] as f32 * t.v[n].rhw);
                let sum = 1.0 / (persp[0] + persp[1] + persp[2]);
                for n in 0..s.interps.min(INTERPS) {
                    for c in 0..4 {
                        state.r[n][c][i] = if s.flat >> n & 1 != 0 {
                            t.v[0].v[n][c]
                        } else {
                            (t.v[0].v[n][c] * persp[0] + t.v[1].v[n][c] * persp[1] + t.v[2].v[n][c] * persp[2]) * sum
                        };
                    }
                }
                if let Some(n) = s.param_gen {
                    // Position with the facing and point flags in the signs.
                    let st = if t.sprite { [w[1] as f32 + w[2] as f32, w[2] as f32] } else { [0.0; 2] };
                    state.r[n][0][i] = if t.back { -(x as f32) } else { x as f32 };
                    state.r[n][1][i] = if t.sprite { -(y as f32) } else { y as f32 };
                    state.r[n][2][i] = st[0];
                    state.r[n][3][i] = st[1];
                }
            }
            state.run(ps, &s.env, 15);
            for i in 0..LANES {
                if state.killed >> i & 1 != 0 {
                    cover[i] = 0;
                }
                if let Some((func, r)) = s.alpha_test
                    && !compare(func, state.out[0][3][i], r) {
                        cover[i] = 0;
                    }
                if s.alpha_to_mask {
                    let samples = 1u32 << (s.msaa.0 + s.msaa.1);
                    let n = (state.out[0][3][i].clamp(0.0, 1.0) * samples as f32 + 0.5) as u32;
                    cover[i] &= (1u32 << n).wrapping_sub(1) as u8;
                }
                if ps.exports >> export::DEPTH & 1 != 0 {
                    z[i] = [state.depth[i]; 4];
                }
            }
        }
        let samples = 1usize << (s.msaa.0 + s.msaa.1);
        for i in 0..LANES {
            if cover[i] == 0 {
                continue;
            }
            let (x, y) = ((qx + (i as i32 & 1)) as u32, (qy + (i as i32 >> 1)) as u32);
            for n in 0..samples {
                if cover[i] >> n & 1 == 0 {
                    continue;
                }
                let sx = (x << s.msaa.0) + (n as u32 & ((1 << s.msaa.0) - 1));
                let sy = (y << s.msaa.1) + (n as u32 >> s.msaa.0);
                if let Some(d) = &s.depth
                    && !self.depth_test(d, sx, sy, z[i][n], t.back) {
                        continue;
                    }
                for (c, out) in s.colors.iter().zip(&state.out) {
                    if let Some(c) = c {
                        self.blend(c, sx, sy, std::array::from_fn(|k| out[k][i] * c.scale));
                    }
                }
            }
        }
    }

    fn depth_test(&self, d: &Depth, x: u32, y: u32, z: f32, back: bool) -> bool {
        let old = self.edram.load(&d.surface, x, y) as u32;
        let (old_z, old_s) = (old >> 8, old & 0xFF);
        let new_z = if d.float {
            format::half::to_20e4(z.max(0.0))
        } else {
            (z.clamp(0.0, 1.0) as f64 * 0xFF_FFFF as f64).round() as u32
        };
        let c = d.control;
        let z_ok = c & 2 == 0 || compare(bits(c, 4, 3), new_z, old_z);
        let mut stencil = old_s;
        let mut s_ok = true;
        if c & 1 != 0 {
            let (refs, at) = if back && c & 0x80 != 0 { (d.back, 20) } else { (d.front, 8) };
            let (r, mask, write) = (refs & 0xFF, refs >> 8 & 0xFF, refs >> 16 & 0xFF);
            s_ok = compare(bits(c, at, 3), r & mask, old_s & mask);
            let op = if !s_ok {
                bits(c, at + 3, 3)
            } else if z_ok {
                bits(c, at + 6, 3)
            } else {
                bits(c, at + 9, 3)
            };
            let new = match op {
                1 => 0,
                2 => r,
                3 => (old_s + 1).min(255),
                4 => old_s.saturating_sub(1),
                5 => !old_s & 0xFF,
                6 => (old_s + 1) & 0xFF,
                7 => old_s.wrapping_sub(1) & 0xFF,
                _ => old_s,
            };
            stencil = old_s & !write | new & write;
        }
        let pass = z_ok && s_ok;
        let depth = if pass && c & 6 == 6 { new_z } else { old_z };
        let new = depth << 8 | stencil;
        if new != old {
            self.edram.store(&d.surface, x, y, new as u64);
        }
        pass
    }

    fn blend(&self, c: &Color, x: u32, y: u32, src: [f32; 4]) {
        if !c.write {
            return;
        }
        let unit = |v: [f32; 4]| if target::normalized(c.format) { v.map(|x| x.clamp(0.0, 1.0)) } else { v };
        let mut out = unit(src);
        let mut old = 0;
        // One, zero, add: a plain write.
        let plain = c.blend & 0x1FFF_1FFF == 0x0001_0001;
        if !plain || c.keep != 0 {
            old = self.edram.load(&c.surface, x, y);
        }
        if !plain {
            let dst = target::load(c.format, old);
            let s = out;
            let k = unit(c.constant);
            let factor = |f: u32, n: usize| match f {
                0 => 0.0,
                1 => 1.0,
                4 => s[n],
                5 => 1.0 - s[n],
                6 => s[3],
                7 => 1.0 - s[3],
                8 => dst[n],
                9 => 1.0 - dst[n],
                10 => dst[3],
                11 => 1.0 - dst[3],
                12 => k[n],
                13 => 1.0 - k[n],
                14 => k[3],
                15 => 1.0 - k[3],
                16 if n == 3 => 1.0,
                16 => s[3].min(1.0 - dst[3]),
                _ => 0.0,
            };
            for n in 0..4 {
                let b = if n == 3 { c.blend >> 16 } else { c.blend };
                let (sf, op, df) = (bits(b, 0, 5), bits(b, 5, 3), bits(b, 8, 5));
                let (p, q) = (s[n] * factor(sf, n), dst[n] * factor(df, n));
                out[n] = match op {
                    0 => p + q,
                    1 => p - q,
                    2 => s[n].min(dst[n]),
                    3 => s[n].max(dst[n]),
                    4 => q - p,
                    _ => p + q,
                };
            }
        }
        let new = target::store(c.format, out);
        self.edram.store(&c.surface, x, y, old & c.keep | new & !c.keep);
    }

    /// Colour target 0 as it is now, first sample of each pixel, as packed
    /// RGBA with its width and height.
    pub fn target(&self, regs: &[u32]) -> (u32, u32, Vec<u8>) {
        let (msaa, info) = (msaa(regs), regs[reg::COLOR_INFO[0]]);
        let format = bits(info, 16, 4);
        let s = Surface::new(info & 0xFFF, pitch(regs) << msaa.0, target::words(format), false);
        let c = scissor(regs);
        let (w, h) = (pitch(regs), c[3].clamp(1, 1080) as u32);
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for n in 0..w * h {
            let v = target::load(format, self.edram.load(&s, n % w << msaa.0, n / w << msaa.1));
            out.extend(v.map(|x| (x.clamp(0.0, 1.0) * 255.0 + 0.5) as u8));
        }
        (w, h, out)
    }

    /// Copy a rectangle of embedded DRAM to memory and/or clear it.
    fn resolve(&mut self, regs: &[u32], window: &Window, verts: &HashMap<u32, Vertex>, ram: &mut [u8]) {
        let points: Vec<Screen> = (0..3).filter_map(|n| verts.get(&n)).map(|v| window.place(v)).collect();
        if points.len() < 3 {
            return;
        }
        let span = |f: fn(&Screen) -> f64| {
            let v = points.iter().map(f);
            let lo = v.clone().fold(f64::MAX, f64::min);
            let hi = v.fold(f64::MIN, f64::max);
            (lo.ceil() as i32, hi.ceil() as i32)
        };
        let ((x0, x1), (y0, y1)) = (span(|p| p.x), span(|p| p.y));
        let c = scissor(regs);
        let (x0, x1) = (x0.max(c[0]), x1.min(c[2]));
        let (y0, y1) = (y0.max(c[1]), y1.min(c[3]));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let msaa = msaa(regs);
        let control = regs[reg::COPY_CONTROL];
        let source = control & 7;
        let info = regs[reg::COPY_DEST_INFO];
        let command = bits(control, 20, 2);
        let depth = Surface::new(regs[reg::DEPTH_INFO] & 0xFFF, pitch(regs) << msaa.0, 1, true);
        let float = regs[reg::DEPTH_INFO] >> 16 & 1 != 0;
        let color = (source < 4).then(|| {
            let ci = regs[reg::COLOR_INFO[source as usize]];
            let f = bits(ci, 16, 4);
            (Surface::new(ci & 0xFFF, pitch(regs) << msaa.0, target::words(f), false), f, sbits(ci, 20, 6))
        });
        let format = bits(info, 7, 6) as u8;
        let endian = Endian::new(info & 7);
        let dest = Dest {
            base: regs[reg::COPY_DEST_BASE],
            pitch: regs[reg::COPY_DEST_PITCH] & 0x3FFF,
            height: bits(regs[reg::COPY_DEST_PITCH], 16, 14),
            volume: info & 8 != 0,
            slice: bits(info, 4, 3),
            endian,
        };
        if command == 2 {
            self.note("resolve with constant one".into());
        }
        let (clear_color, clear_depth) = (control >> 8 & 1 != 0, control >> 9 & 1 != 0);
        // A null copy reads the pixels without storing them; one that
        // clears is only there for the clear.
        if command < 2 || command == 3 && !clear_color && !clear_depth {
            // Average of the samples the copy selects.
            let select = bits(control, 4, 3);
            let picks: &[u32] = match select {
                0..=3 => &[[0], [1], [2], [3]][select as usize],
                4 => &[0, 1],
                5 => &[2, 3],
                _ => &[0, 1, 2, 3],
            };
            let samples = 1u32 << (msaa.0 + msaa.1);
            let place = |x: i32, y: i32, n: u32| {
                let n = n % samples;
                (((x as u32) << msaa.0) + (n & ((1 << msaa.0) - 1)), ((y as u32) << msaa.1) + (n >> msaa.0))
            };
            let scale = (sbits(info, 16, 6) as f32).exp2();
            let swap = info >> 24 & 1 != 0;
            let mut unknown = false;
            let mut hash = self.hash;
            for y in y0..y1 {
                for x in x0..x1 {
                    let (value, size) = if let Some((surface, f, bias)) = color {
                        let mut v = [0f32; 4];
                        for &n in picks {
                            let (sx, sy) = place(x, y, n);
                            let s = target::load(f, self.edram.load(&surface, sx, sy));
                            for c in 0..4 {
                                v[c] += s[c] / picks.len() as f32;
                            }
                        }
                        let scale = scale * (-bias as f32).exp2();
                        // The gamma format is copied still encoded.
                        let mut v = if f == 1 { [format::to_gamma(v[0]), format::to_gamma(v[1]), format::to_gamma(v[2]), v[3]] } else { v };
                        v = v.map(|c| c * scale);
                        if swap {
                            v.swap(0, 2);
                        }
                        match format::encode(format, v) {
                            Some(e) => e,
                            None => {
                                unknown = true;
                                continue;
                            }
                        }
                    } else {
                        let (sx, sy) = place(x, y, picks[0]);
                        let raw = self.edram.load(&depth, sx, sy) as u32;
                        if format == 36 {
                            let z = if float { format::half::from_20e4(raw >> 8) } else { (raw >> 8) as f32 / 0xFF_FFFF as f32 };
                            (z.to_bits() as u128, 4)
                        } else {
                            (raw as u128, 4)
                        }
                    };
                    if command != 3 {
                        dest.write(ram, x as u32, y as u32, value, size);
                    }
                    let v = value as u64 ^ (value >> 64) as u64;
                    hash = (hash ^ v).wrapping_mul(0x100_0000_01B3).rotate_left(23);
                }
            }
            self.hash = hash;
            if unknown {
                self.note(format!("resolve to texture format {format}"));
            }
        }
        let fill = |s: &Surface, v: u64| {
            for y in (y0 as u32) << msaa.1..(y1 as u32) << msaa.1 {
                for x in (x0 as u32) << msaa.0..(x1 as u32) << msaa.0 {
                    self.edram.store(s, x, y, v);
                }
            }
        };
        if let (true, Some((s, _, _))) = (clear_color, &color) {
            let hi = regs[reg::COLOR_CLEAR] as u64;
            fill(s, if s.words == 2 { hi << 32 | regs[reg::COLOR_CLEAR_LO] as u64 } else { hi });
        }
        if clear_depth {
            fill(&depth, regs[reg::DEPTH_CLEAR] as u64);
        }
    }
}

struct Dest {
    base: u32,
    pitch: u32,
    height: u32,
    volume: bool,
    slice: u32,
    endian: Endian,
}

impl Dest {
    fn write(&self, ram: &mut [u8], x: u32, y: u32, value: u128, size: u32) {
        let log2 = size.trailing_zeros();
        let at = if self.volume {
            tiled_3d(x, y, self.slice, self.pitch, self.height, log2)
        } else {
            tiled_2d(x, y, self.pitch, log2)
        };
        let at = (self.base.wrapping_add(at) & 0x1FFF_FFFF) as usize;
        let mut b = value.to_le_bytes();
        let n = size as usize;
        if n < 4 {
            // The swap covers the whole dword the pixel lies in.
            let word = at & !3;
            if let Some(w) = ram.get_mut(word..word + 4) {
                self.endian.apply(w);
                w[at & 3..(at & 3) + n].copy_from_slice(&b[..n]);
                self.endian.apply(w);
            }
            return;
        }
        self.endian.apply(&mut b[..n]);
        if let Some(d) = ram.get_mut(at..at + n) {
            d.copy_from_slice(&b[..n]);
        }
    }
}

fn pitch(regs: &[u32]) -> u32 {
    regs[reg::SURFACE_INFO] & 0x3FFF
}

/// log2 of the samples per pixel in x and y.
fn msaa(regs: &[u32]) -> (u32, u32) {
    match bits(regs[reg::SURFACE_INFO], 16, 2) {
        0 => (0, 0),
        1 => (0, 1),
        _ => (1, 1),
    }
}

/// Pixel bounds: left, top, right, bottom (the last two exclusive).
fn scissor(regs: &[u32]) -> [i32; 4] {
    let (tl, br) = (regs[reg::WINDOW_SCISSOR_TL], regs[reg::WINDOW_SCISSOR_BR]);
    let (mut dx, mut dy) = (0, 0);
    if tl >> 31 == 0 {
        (dx, dy) = window_offset(regs);
    }
    let (stl, sbr) = (regs[reg::SCREEN_SCISSOR_TL], regs[reg::SCREEN_SCISSOR_BR]);
    let limit = |v: u32| if v == 0 { 8192 } else { v as i32 };
    [
        (bits(tl, 0, 14) as i32 + dx).max(sbits(stl, 0, 15)).max(0),
        (bits(tl, 16, 14) as i32 + dy).max(sbits(stl, 16, 15)).max(0),
        (bits(br, 0, 14) as i32 + dx).min(limit(bits(sbr, 0, 15))).min(pitch(regs) as i32),
        (bits(br, 16, 14) as i32 + dy).min(limit(bits(sbr, 16, 15))),
    ]
}

fn window_offset(regs: &[u32]) -> (i32, i32) {
    let v = regs[reg::WINDOW_OFFSET];
    (sbits(v, 0, 15), sbits(v, 16, 15))
}

fn color_state(regs: &[u32], n: usize, msaa: (u32, u32), exports: u64) -> Option<Color> {
    let mask = regs[reg::COLOR_MASK] >> (4 * n) & 15;
    if mask == 0 || exports >> n & 1 == 0 {
        return None;
    }
    let info = regs[reg::COLOR_INFO[n]];
    let format = bits(info, 16, 4);
    let comps = target::component_masks(format);
    let write = (0..4).filter(|c| mask >> c & 1 != 0).fold(0, |m, c| m | comps[c]);
    let all = comps.iter().fold(0, |m, c| m | c);
    Some(Color {
        surface: Surface::new(info & 0xFFF, pitch(regs) << msaa.0, target::words(format), false),
        format,
        keep: all & !write,
        write: write != 0,
        blend: regs[reg::BLENDCONTROL[n]],
        constant: std::array::from_fn(|c| f32::from_bits(regs[reg::BLEND_RED + c])),
        scale: (sbits(info, 20, 6) as f32).exp2(),
    })
}

fn depth_state(regs: &[u32], msaa: (u32, u32)) -> Option<Depth> {
    let control = regs[reg::DEPTHCONTROL];
    if control & 3 == 0 {
        return None;
    }
    let info = regs[reg::DEPTH_INFO];
    Some(Depth {
        surface: Surface::new(info & 0xFFF, pitch(regs) << msaa.0, 1, true),
        float: info >> 16 & 1 != 0,
        control,
        front: regs[reg::STENCIL],
        back: regs[reg::STENCIL_BACK],
    })
}

/// Run the vertex shader once per distinct index.
fn shade_vertices(vs: &Shader, env: &Env, list: &[u32], reset: Option<u32>) -> HashMap<u32, Vertex> {
    let offset = env.regs[reg::INDX_OFFSET];
    let mut unique: Vec<u32> = list.iter().copied().filter(|&i| Some(i) != reset).collect();
    unique.sort_unstable();
    unique.dedup();
    let mut out = HashMap::with_capacity(unique.len());
    let mut s = Box::new(State::default());
    for group in unique.chunks(LANES) {
        s.r = [Default::default(); 64];
        s.out = Default::default();
        s.position = [[0.0; LANES], [0.0; LANES], [0.0; LANES], [1.0; LANES]];
        s.misc = Default::default();
        for (i, &n) in group.iter().enumerate() {
            s.r[0][0][i] = (n.wrapping_add(offset) & 0xFF_FFFF) as f32;
        }
        s.run(vs, env, (1 << group.len()) - 1);
        for (i, &n) in group.iter().enumerate() {
            out.insert(
                n,
                Vertex {
                    pos: std::array::from_fn(|c| s.position[c][i]),
                    v: std::array::from_fn(|k| std::array::from_fn(|c| s.out[k][c][i])),
                    size: if vs.exports >> export::POINT_SIZE & 1 != 0 { s.misc[0][i] } else { -1.0 },
                },
            );
        }
    }
    out
}

/// Split the index list into primitives of 1, 2 or 3 vertices. None for
/// types that are not implemented.
fn assemble(prim: u32, list: &[u32], reset: Option<u32>) -> Option<Vec<[u32; 3]>> {
    let mut out = Vec::new();
    for run in list.split(|i| Some(*i) == reset) {
        let n = run.len();
        match prim {
            1 => out.extend(run.iter().map(|&a| [a; 3])),
            2 => out.extend(run.as_chunks::<2>().0.iter().map(|c| [c[0], c[1], c[1]])),
            3 | 12 => {
                out.extend(run.windows(2).map(|c| [c[0], c[1], c[1]]));
                if prim == 12 && n > 2 {
                    out.push([run[n - 1], run[0], run[0]]);
                }
            }
            4 | 8 => out.extend(run.as_chunks::<3>().0.iter().map(|c| [c[0], c[1], c[2]])),
            5 | 15 => out.extend((2..n).map(|i| [run[0], run[i - 1], run[i]])),
            6 => out.extend((2..n).map(|i| if i & 1 == 0 { [run[i - 2], run[i - 1], run[i]] } else { [run[i - 1], run[i - 2], run[i]] })),
            13 => {
                for c in run.as_chunks::<4>().0 {
                    out.push([c[0], c[1], c[2]]);
                    out.push([c[0], c[2], c[3]]);
                }
            }
            14 => {
                for i in (3..n).step_by(2) {
                    out.push([run[i - 3], run[i - 2], run[i - 1]]);
                    out.push([run[i - 1], run[i - 2], run[i]]);
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Clip space to window space.
struct Window {
    scale: [f32; 3],
    offset: [f32; 3],
    /// The shader already divided xy, z by w.
    xy_divided: bool,
    z_divided: bool,
    /// The shader exports w rather than 1/w.
    w_plain: bool,
    clip: bool,
    half: f32,
    shift: (i32, i32),
}

impl Window {
    fn new(regs: &[u32]) -> Window {
        let vte = regs[reg::VTE_CNTL];
        let f = |n: usize| f32::from_bits(regs[reg::VPORT + n]);
        let on = |bit: u32| vte >> bit & 1 != 0;
        let mode = regs[reg::SC_MODE_CNTL];
        Window {
            scale: [0, 1, 2].map(|n| if on(2 * n) { f(2 * n as usize) } else { 1.0 }),
            offset: [0, 1, 2].map(|n| if on(2 * n + 1) { f(2 * n as usize + 1) } else { 0.0 }),
            xy_divided: on(8),
            z_divided: on(9),
            w_plain: on(10),
            clip: regs[reg::CLIP_CNTL] >> 16 & 1 == 0,
            // Pixel centres on whole numbers (Direct3D 9) or on halves.
            half: if regs[reg::VTX_CNTL] & 1 != 0 { 0.5 } else { 0.0 },
            shift: if mode >> 16 & 1 != 0 { window_offset(regs) } else { (0, 0) },
        }
    }

    fn rhw(&self, w: f32) -> f32 {
        if self.w_plain { 1.0 / w } else { w }
    }

    /// Window position of a vertex, in pixels with centres on integers.
    fn place(&self, v: &Vertex) -> Screen {
        let rhw = self.rhw(v.pos[3]);
        let xy = if self.xy_divided { 1.0 } else { rhw };
        let z = if self.z_divided { 1.0 } else { rhw };
        let at = |n: usize, m: f32| v.pos[n] * m * self.scale[n] + self.offset[n];
        let fix = |v: f32| if v.is_finite() { v.clamp(-65536.0, 65536.0) } else { 0.0 };
        Screen {
            x: (fix(at(0, xy)) - self.half) as f64 + self.shift.0 as f64,
            y: (fix(at(1, xy)) - self.half) as f64 + self.shift.1 as f64,
            z: at(2, z),
            rhw,
            v: v.v,
        }
    }

    /// Clip a polygon against the view volume (and w > 0).
    fn clip(&self, tri: [Vertex; 3], gl: bool) -> Vec<Vertex> {
        let mut poly = tri.to_vec();
        // The guard band keeps window coordinates in the exact range.
        let guard = 16.0;
        type Plane<'a> = &'a dyn Fn(&[f32; 4]) -> f32;
        let planes: [Plane; 7] = [
            &|p| p[3] - 1e-6,
            &|p| if gl { p[2] + p[3] } else { p[2] },
            &|p| p[3] - p[2],
            &|p| guard * p[3] - p[0],
            &|p| guard * p[3] + p[0],
            &|p| guard * p[3] - p[1],
            &|p| guard * p[3] + p[1],
        ];
        for f in planes {
            if poly.iter().all(|v| f(&v.pos) >= 0.0) {
                continue;
            }
            let mut next = Vec::with_capacity(poly.len() + 1);
            for i in 0..poly.len() {
                let (a, b) = (&poly[i], &poly[(i + 1) % poly.len()]);
                let (da, db) = (f(&a.pos), f(&b.pos));
                if da >= 0.0 {
                    next.push(*a);
                }
                if (da >= 0.0) != (db >= 0.0) {
                    next.push(a.mix(b, da / (da - db)));
                }
            }
            poly = next;
        }
        poly
    }

    fn triangles(&self, regs: &[u32], prim: u32, prims: &[[u32; 3]], verts: &HashMap<u32, Vertex>) -> Vec<Triangle> {
        let mode = regs[reg::SC_MODE_CNTL];
        let (cull_front, cull_back, cw_front) = (mode & 1 != 0, mode & 2 != 0, mode & 4 != 0);
        let gl = regs[reg::CLIP_CNTL] >> 19 & 1 == 0;
        // Clipping needs a real w; pre-transformed vertices skip it.
        let clip = self.clip && self.w_plain && !self.xy_divided;
        let mut out = Vec::with_capacity(prims.len());
        for p in prims {
            let v = p.map(|i| verts[&i]);
            match prim {
                1 => {
                    let s = self.place(&v[0]);
                    let (h, w) = (regs[reg::POINT_SIZE] & 0xFFFF, regs[reg::POINT_SIZE] >> 16);
                    let (hw, hh) = if v[0].size >= 0.0 { (v[0].size / 2.0, v[0].size / 2.0) } else { (w as f32 / 16.0, h as f32 / 16.0) };
                    let corner = |x: f32, y: f32| Screen { x: s.x + (x * hw) as f64, y: s.y + (y * hh) as f64, ..s };
                    let c = [corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)];
                    out.push(Triangle { v: [c[0], c[1], c[2]], back: false, sprite: true });
                    out.push(Triangle { v: [c[0], c[2], c[3]], back: false, sprite: true });
                    continue;
                }
                2 | 3 | 12 => {
                    let ends = if clip { self.clip(v, gl) } else { v.to_vec() };
                    if ends.len() < 2 {
                        continue;
                    }
                    let (a, b) = (self.place(&ends[0]), self.place(&ends[1]));
                    let half = ((regs[reg::LINE_CNTL] & 0xFFFF).max(8) as f64) / 16.0;
                    // Widen across the minor axis.
                    let (dx, dy) = if (b.x - a.x).abs() >= (b.y - a.y).abs() { (0.0, half) } else { (half, 0.0) };
                    let mv = |s: Screen, k: f64| Screen { x: s.x + k * dx, y: s.y + k * dy, ..s };
                    let c = [mv(a, -1.0), mv(b, -1.0), mv(b, 1.0), mv(a, 1.0)];
                    out.push(Triangle { v: [c[0], c[1], c[2]], back: false, sprite: false });
                    out.push(Triangle { v: [c[0], c[2], c[3]], back: false, sprite: false });
                    continue;
                }
                8 => {
                    // The fourth corner mirrors the one opposite the
                    // longest side.
                    let s = v.map(|v| self.place(&v));
                    let len = |a: &Screen, b: &Screen| (a.x - b.x).powi(2) + (a.y - b.y).powi(2);
                    let d = [len(&s[1], &s[2]), len(&s[2], &s[0]), len(&s[0], &s[1])];
                    let k = (0..3).max_by(|&a, &b| d[a].total_cmp(&d[b])).unwrap();
                    let (o, a, b) = (s[k], s[(k + 1) % 3], s[(k + 2) % 3]);
                    let fourth = Screen {
                        x: a.x + b.x - o.x,
                        y: a.y + b.y - o.y,
                        z: a.z + b.z - o.z,
                        rhw: a.rhw + b.rhw - o.rhw,
                        v: std::array::from_fn(|n| std::array::from_fn(|c| a.v[n][c] + b.v[n][c] - o.v[n][c])),
                    };
                    out.push(Triangle { v: [o, a, b], back: false, sprite: false });
                    out.push(Triangle { v: [fourth, b, a], back: false, sprite: false });
                    continue;
                }
                _ => {}
            }
            let poly = if clip { self.clip(v, gl) } else { v.to_vec() };
            let s: Vec<Screen> = poly.iter().map(|v| self.place(v)).collect();
            for i in 2..s.len() {
                let t = [s[0], s[i - 1], s[i]];
                // Positive area is clockwise with y pointing down.
                let area = (t[1].x - t[0].x) * (t[2].y - t[0].y) - (t[2].x - t[0].x) * (t[1].y - t[0].y);
                let back = (area > 0.0) != cw_front;
                if back && cull_back || !back && cull_front {
                    continue;
                }
                out.push(Triangle { v: t, back, sprite: false });
            }
        }
        out
    }
}

/// Pixels a triangle can touch, within the clip rectangle.
fn bounds(v: &[Screen; 3], clip: &[i32; 4]) -> Option<[i32; 4]> {
    let min = |f: fn(&Screen) -> f64| v.iter().map(f).fold(f64::MAX, f64::min);
    let max = |f: fn(&Screen) -> f64| v.iter().map(f).fold(f64::MIN, f64::max);
    // Half a pixel of slack covers the multisample positions.
    let b = [
        ((min(|s| s.x) - 0.5).ceil() as i32).max(clip[0]),
        ((min(|s| s.y) - 0.5).ceil() as i32).max(clip[1]),
        ((max(|s| s.x) + 0.5).floor() as i32 + 1).min(clip[2]),
        ((max(|s| s.y) + 0.5).floor() as i32 + 1).min(clip[3]),
    ];
    (b[0] < b[2] && b[1] < b[3]).then_some(b)
}

xe_state::state!(Renderer { edram, hash } skip { shaders, notes });
