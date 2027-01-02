//! Draw calls: vertex assembly, clipping, rasterization, the output merger
//! and resolves from embedded DRAM to memory.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex};

use rayon::prelude::*;

use crate::edram::{Edram, Surface, TILES};
use crate::fetch::{Image, Texture, tiled_2d, tiled_3d};
use crate::format::{self, Endian, target};
use crate::shader::{Env, Kind, LANES, Mask, QUAD, Reg, Shader, State, export, lanes};
use crate::simd::quad::{Edge, Plane, Words};
use crate::simd::{self, F};
use crate::stream::Store;

pub(crate) mod reg {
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
    /// Scale and offset for front faces, then for back faces.
    pub const POLY_OFFSET: usize = 0x2380;
    pub const USER_CLIP: usize = 0x2388;
    pub const COPY_CONTROL: usize = 0x2318;
    pub const COPY_DEST_BASE: usize = 0x2319;
    pub const COPY_DEST_PITCH: usize = 0x231A;
    pub const COPY_DEST_INFO: usize = 0x231B;
    pub const DEPTH_CLEAR: usize = 0x231D;
    pub const COLOR_CLEAR: usize = 0x231E;
    pub const COLOR_CLEAR_LO: usize = 0x231F;
    pub const FETCH: usize = 0x4800;
    /// Past the constants shaders use.
    pub const SHADER_END: usize = 0x4928;
}

pub(crate) fn bits(v: u32, at: u32, n: u32) -> u32 {
    (v >> at) & ((1 << n) - 1)
}

pub(crate) fn sbits(v: u32, at: u32, n: u32) -> i32 {
    ((v << (32 - at - n)) as i32) >> (32 - n)
}

/// Where a draw's vertex indices come from.
#[derive(Debug, Clone)]
pub enum Indices {
    Auto(u32),
    List(Vec<u32>),
}

impl Indices {
    fn len(&self) -> usize {
        match self {
            Indices::Auto(n) => *n as usize,
            Indices::List(l) => l.len(),
        }
    }

    fn list(&self) -> Cow<'_, [u32]> {
        match self {
            Indices::Auto(n) => (0..*n).collect::<Vec<u32>>().into(),
            Indices::List(l) => l.into(),
        }
    }
}

/// The registers a draw may look at: the rendering state, and what shaders
/// read.
const KEPT: [Range<usize>; 2] = [0x2000..0x2400, 0x4000..reg::SHADER_END];

/// The index that starts a new strip or fan.
fn reset(regs: &[u32]) -> Option<u32> {
    (regs[reg::SC_MODE_CNTL] >> 21 & 1 != 0).then_some(regs[reg::RESET_INDX])
}

const INTERPS: usize = 16;

/// A corner of a polygon that is being clipped.
#[derive(Clone, Copy)]
struct Vertex {
    pos: [f32; 4],
    v: [[f32; 4]; INTERPS],
}

impl Vertex {
    fn mix(&self, o: &Vertex, t: f32) -> Vertex {
        let m = |a: f32, b: f32| a + (b - a) * t;
        Vertex {
            pos: std::array::from_fn(|c| m(self.pos[c], o.pos[c])),
            v: std::array::from_fn(|n| std::array::from_fn(|c| m(self.v[n][c], o.v[n][c]))),
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Position {
    /// Clip space, or window space with 1 in w when there is no transform.
    pos: [f32; 4],
    size: f32,
}

/// The vertices a draw uses, each shaded once.
pub(crate) struct Vertices {
    /// Their indices, in order.
    numbers: Vec<u32>,
    /// The place in `numbers` of each index from the first to the last, unless
    /// they are too far apart for that.
    places: Vec<u32>,
    positions: Vec<Position>,
    /// `width` interpolators for each vertex.
    values: Vec<[f32; 4]>,
    width: usize,
}

impl Vertices {
    fn place(&self, index: u32) -> usize {
        match self.places.is_empty() {
            true => self.numbers.binary_search(&index).unwrap(),
            false => self.places[(index - self.numbers[0]) as usize] as usize,
        }
    }

    fn get(&self, index: u32) -> Option<&Position> {
        self.numbers.binary_search(&index).ok().map(|n| &self.positions[n])
    }
}

/// A vertex in window space.
#[derive(Debug, Clone, Copy)]
struct Screen {
    x: f64,
    y: f64,
    z: f32,
    rhw: f32,
}

/// A triangle that touches the clip rectangle.
struct Triangle {
    /// Edge functions in 1/256 pixels. Edge n is opposite corner n: the value
    /// is a*x + b*y + c, positive inside.
    edges: [(i64, i64, i64); 3],
    inv: f64,
    z: [f32; 3],
    rhw: [f32; 3],
    /// Where the interpolators of each corner are: in [`Vertices::values`],
    /// and after those in [`Part::values`].
    v: [u32; 3],
    /// Pixels it can touch.
    bounds: [i32; 4],
    back: bool,
    /// The first or second half of a point sprite, or 0.
    sprite: u8,
}

/// Pixels across and down that one thread draws at a time. Such a cell is made
/// of whole EDRAM tiles whatever the format and the samples per pixel, so
/// cells can be drawn beside each other.
const CELL: [i32; 2] = [160, 16];

/// The columns and rows of cells that pixels are in.
fn cells(b: [i32; 4]) -> [Range<i32>; 2] {
    [0, 1].map(|n| b[n] / CELL[n]..(b[n + 2] - 1) / CELL[n] + 1)
}

/// The pixels that triangles can touch.
fn extent<'a>(triangles: impl Iterator<Item = &'a Triangle>) -> [i32; 4] {
    let join = |a: [i32; 4], b: [i32; 4]| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])];
    triangles.map(|t| t.bounds).reduce(join).unwrap_or_default()
}

/// Some of a draw's triangles.
#[derive(Default)]
struct Part {
    triangles: Vec<Triangle>,
    /// Interpolators of corners that are not vertices of the draw.
    values: Vec<[f32; 4]>,
    /// The cells with triangles, and by row where those of each start in
    /// `order`.
    cells: [Range<i32>; 2],
    starts: Vec<u32>,
    order: Vec<u32>,
}

impl Part {
    fn sort(&mut self) {
        self.cells = cells(extent(self.triangles.iter()));
        let [columns, rows] = self.cells.clone();
        let within = |t: &Triangle| {
            let [across, down] = cells(t.bounds);
            let (first, width) = (columns.start, columns.len());
            down.flat_map(move |y| across.clone().map(move |x| (y - rows.start) as usize * width + (x - first) as usize))
        };
        self.starts = vec![0; columns.len() * rows.len() + 1];
        for n in self.triangles.iter().flat_map(within) {
            self.starts[n + 1] += 1;
        }
        for n in 1..self.starts.len() {
            self.starts[n] += self.starts[n - 1];
        }
        let mut next = self.starts.clone();
        self.order = vec![0; *self.starts.last().unwrap() as usize];
        for (n, t) in self.triangles.iter().enumerate() {
            for c in within(t) {
                self.order[next[c] as usize] = n as u32;
                next[c] += 1;
            }
        }
    }

    /// The triangles in a cell, or all, in the order they were drawn.
    fn cell(&self, cell: Option<[i32; 2]>) -> impl Iterator<Item = &Triangle> {
        let [columns, rows] = &self.cells;
        let (all, range) = match cell {
            None => (&self.triangles[..], 0..0),
            Some([x, y]) if columns.contains(&x) && rows.contains(&y) => {
                let n = (y - rows.start) as usize * columns.len() + (x - columns.start) as usize;
                (&[][..], self.starts[n] as usize..self.starts[n + 1] as usize)
            }
            _ => (&[][..], 0..0),
        };
        all.iter().chain(self.order[range].iter().map(|&n| &self.triangles[n as usize]))
    }
}

/// The shaded and clipped triangles of a draw.
struct Geometry {
    vertices: Vertices,
    parts: Vec<Part>,
    /// Where samples are, by their number.
    offsets: [(i64, i64); 4],
    /// Two of the surfaces share tiles, so the order in which samples are
    /// tested and written shows.
    overlap: bool,
}

/// A texture kept from one draw to the next.
struct Cached {
    image: Arc<Image>,
    source: u64,
    /// The epoch in which `source` was last known to be right.
    epoch: u64,
}

/// Most texels to keep decoded, at 16 bytes each.
const CACHE: usize = 32 << 20;

pub struct Renderer {
    pub edram: Edram,
    shaders: HashMap<(bool, Vec<u32>), Arc<Shader>>,
    /// Textures by fetch constant.
    images: HashMap<[u32; 6], Cached>,
    /// Draws that are waiting for the render threads. All of them use the
    /// same surfaces, so each cell can work through the list alone.
    queue: Vec<Job>,
    /// Register files of draws that are done, to use again.
    spare: Vec<Vec<u32>>,
    /// The surface registers of the queued draws.
    surfaces: [u32; 6],
    /// Counts the times memory may have changed under the textures.
    epoch: u64,
    pub(crate) stored: Vec<Store>,
    pool: rayon::ThreadPool,
    /// Hash of every pixel resolves read since it was last cleared.
    pub hash: u64,
    /// Samples that passed the depth and stencil tests, ever.
    pub passed: AtomicU32,
    /// Things games asked for that are not implemented, each once.
    pub notes: Vec<String>,
}

impl Default for Renderer {
    fn default() -> Self {
        // One thread per core and some left over: shading gains little from
        // the second hardware thread of a core.
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get() / 2).max(1);
        Renderer {
            edram: Edram::default(),
            shaders: HashMap::new(),
            images: HashMap::new(),
            queue: Vec::new(),
            spare: Vec::new(),
            surfaces: [0; 6],
            epoch: 0,
            stored: Vec::new(),
            passed: AtomicU32::new(0),
            pool: rayon::ThreadPoolBuilder::new().num_threads(threads).build().expect("render threads"),
            hash: 0,
            notes: Vec::new(),
        }
    }
}

impl std::fmt::Debug for Renderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Renderer({} shaders)", self.shaders.len())
    }
}

impl Triangle {
    /// Barycentric weight of a corner at each pixel centre of a quad.
    fn weight(&self, corner: usize, x: i32, y: i32) -> Plane {
        let (a, b, c) = self.edges[corner];
        Plane::new(x, y, [a as f64 * ONE as f64, b as f64 * ONE as f64, c as f64], self.inv)
    }

    /// Depth of a sample that is this far from the pixel centre, as a plane.
    fn depth(&self, (x, y): (i64, i64)) -> [f64; 3] {
        let mut p = [0.0; 3];
        for (&z, &(a, b, c)) in self.z.iter().zip(&self.edges) {
            for (p, k) in p.iter_mut().zip([a as f64 * ONE as f64, b as f64 * ONE as f64, (c + a * x + b * y) as f64]) {
                *p += z as f64 * k;
            }
        }
        p
    }
}

/// Pixels of a triangle waiting to be shaded.
struct Quad<'a> {
    t: &'a Triangle,
    /// Interpolators of the corners.
    values: [&'a [[f32; 4]]; 3],
    x: i32,
    y: i32,
    /// For each sample the pixels where it is covered, a bit each.
    cover: [u8; 4],
}

/// Quads that are shaded together.
const QUADS: usize = LANES / QUAD;

/// What each thread draws with.
struct Worker<'a> {
    state: Box<State>,
    quads: Vec<Quad<'a>>,
    /// Samples that passed the depth and stencil tests.
    passed: u32,
}

impl Default for Worker<'_> {
    fn default() -> Self {
        Worker { state: Default::default(), quads: Vec::with_capacity(QUADS), passed: 0 }
    }
}

/// One draw waiting for its turn, with the rendering state decoded from the
/// register file.
struct Job {
    /// The registers in [`KEPT`].
    regs: Vec<u32>,
    vs: Arc<Shader>,
    vertex_textures: Vec<Option<Arc<Image>>>,
    prim: u32,
    indices: Indices,
    textures: Vec<Option<Arc<Image>>>,
    ps: Option<Arc<Shader>>,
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
    /// The shader sets the depth.
    moves: bool,
    /// The shader has a say in which samples are drawn or how deep they are.
    late: bool,
    /// The shader writes to memory. It then runs for hidden pixels too, as it
    /// does on a graphics card. What the console does with those is not known.
    stores: bool,
    /// What is drawn depends on what was there.
    mixes: bool,
}

impl Job {
    /// Sample positions relative to the pixel centre, in 1/256 pixels.
    fn offsets(&self) -> [(i64, i64); 4] {
        std::array::from_fn(|n| {
            let (x, y) = (n as i64 & ((1 << self.msaa.0) - 1), n as i64 >> self.msaa.0);
            let off = |i: i64, log: u32| if log == 0 { 0 } else { (2 * i - 1) * ONE / 4 };
            (off(x, self.msaa.0), off(y, self.msaa.1))
        })
    }

    fn surfaces(&self) -> impl Iterator<Item = Surface> {
        self.depth.iter().map(|d| d.surface).chain(self.colors.iter().flatten().map(|c| c.surface))
    }

    /// Whether any two of `surfaces`, or the ends of one, share tiles in the
    /// rows of these pixels.
    fn overlaps(&self, surfaces: impl Iterator<Item = Surface>, b: [i32; 4]) -> bool {
        let tiles: Vec<(u32, u32)> = surfaces.map(|s| s.tiles((b[1] as u32) << self.msaa.1..(b[3] as u32) << self.msaa.1)).collect();
        let apart = |a: (u32, u32), b: (u32, u32)| (b.0 + TILES - a.0) % TILES >= a.1 && (a.0 + TILES - b.0) % TILES >= b.1;
        (0..tiles.len()).any(|n| tiles[n].1 > TILES || tiles[..n].iter().any(|&t| !apart(t, tiles[n])))
    }
}

#[derive(Clone, Copy)]
struct Color {
    surface: Surface,
    format: u32,
    /// Mask of stored bits the draw may change.
    keep: u64,
    blend: u32,
    constant: [f32; 4],
    scale: f32,
}

impl Color {
    /// One, zero, add: a plain write.
    fn plain(&self) -> bool {
        self.blend & 0x1FFF_1FFF == 0x0001_0001
    }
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

/// [`compare`] for each pixel of a quad.
fn compare_quad(func: u32, a: Words, b: Words) -> Words {
    let on = |bit: u32| Words::splat(if func & bit != 0 { !0 } else { 0 });
    let less = Words::and(on(1), Words::gt(b, a));
    let equal = Words::and(on(2), Words::eq(a, b));
    Words::or(Words::or(less, equal), Words::and(on(4), Words::gt(a, b)))
}

impl Depth {
    /// Test a sample of each pixel of a quad: what to store, and the pixels
    /// that pass.
    fn test(&self, old: Words, z: Plane, back: bool) -> (Words, Words) {
        let c = self.control;
        let byte = Words::splat(0xFF);
        let (old_z, old_s) = (Words::down8(old), Words::and(old, byte));
        let new_z = if self.float { z.float24() } else { z.unorm24() };
        let z_ok = if c & 2 == 0 { Words::splat(!0) } else { compare_quad(bits(c, 4, 3), new_z, old_z) };
        let (mut pass, mut stencil) = (z_ok, old_s);
        if c & 1 != 0 {
            let (refs, at) = if back && c & 0x80 != 0 { (self.back, 20) } else { (self.front, 8) };
            let [r, mask, write] = [0, 8, 16].map(|at| Words::splat(refs >> at & 0xFF));
            let s_ok = compare_quad(bits(c, at, 3), Words::and(r, mask), Words::and(old_s, mask));
            let one = Words::splat(1);
            let op = |at: u32| match bits(c, at, 3) {
                1 => Words::splat(0),
                2 => r,
                3 => Words::min(Words::add(old_s, one), byte),
                4 => Words::max(Words::sub(old_s, one), Words::splat(0)),
                5 => Words::sub(byte, old_s),
                6 => Words::and(Words::add(old_s, one), byte),
                7 => Words::and(Words::sub(old_s, one), byte),
                _ => old_s,
            };
            let new = Words::select(s_ok, Words::select(z_ok, op(at + 6), op(at + 9)), op(at + 3));
            stencil = Words::or(Words::without(write, old_s), Words::and(new, write));
            pass = Words::and(z_ok, s_ok);
        }
        let depth = if c & 6 == 6 { Words::select(pass, new_z, old_z) } else { old_z };
        (Words::or(Words::up8(depth), stencil), pass)
    }

    /// Whether what fails the test now would also fail it after more of the
    /// same draw. Only then may it be dropped without being shaded.
    fn settles(&self) -> bool {
        self.control & 3 == 2 && bits(self.control, 4, 3) != 5
    }
}

impl Renderer {
    fn note(&mut self, s: String) {
        if !self.notes.contains(&s) && self.notes.len() < 200 {
            self.notes.push(s);
        }
    }

    fn shader(&mut self, kind: Kind, words: &[u32]) -> Arc<Shader> {
        let key = (kind == Kind::Vertex, words.to_vec());
        if let Some(s) = self.shaders.get(&key) {
            return s.clone();
        }
        let s = Arc::new(Shader::new(kind, words));
        for u in &s.unsupported {
            self.note(format!("shader: {u}"));
        }
        self.shaders.insert(key, s.clone());
        s
    }

    /// Memory is about to change, or has changed since the last flush.
    pub fn memory_changed(&mut self, ram: &[u8]) {
        self.flush(ram);
        self.epoch += 1;
    }

    fn image(&mut self, constant: &[u32], ram: &[u8]) -> Option<Arc<Image>> {
        let key: [u32; 6] = constant.try_into().unwrap();
        if let Some(c) = self.images.get_mut(&key) {
            if c.epoch == self.epoch {
                return Some(c.image.clone());
            }
            c.epoch = self.epoch;
            let source = c.image.source(ram);
            if c.source != source {
                c.source = source;
                c.image = Arc::new(Image::new(c.image.texture.clone()));
            }
            return Some(c.image.clone());
        }
        let image = Arc::new(Image::new(Texture::new(constant)?));
        let mut room = CACHE.saturating_sub(image.texels());
        let mut old: Vec<_> = self.images.iter().map(|(k, c)| (c.epoch, *k, c.image.texels())).collect();
        old.sort_unstable_by_key(|o| std::cmp::Reverse(o.0));
        for (_, k, texels) in old {
            if texels > room {
                self.images.remove(&k);
            }
            room = room.saturating_sub(texels);
        }
        self.images.insert(key, Cached { image: image.clone(), source: image.source(ram), epoch: self.epoch });
        Some(image)
    }

    /// Carry out one draw. `code` holds the vertex and pixel microcode.
    /// Pixels may stay queued until a [`Renderer::flush`].
    pub fn draw(&mut self, regs: &[u32], code: &[Vec<u32>; 2], prim: u32, indices: Indices, ram: &mut [u8]) {
        self.stored.clear();
        let mode = regs[reg::MODECONTROL] & 7;
        if !(4..=6).contains(&mode) {
            return;
        }
        let vs = self.shader(Kind::Vertex, &code[0]);
        let ps = self.shader(Kind::Pixel, &code[1]);
        if mode == 6 || !vs.stores && !(mode == 4 && ps.stores) {
            return self.pixels(regs, [vs, ps], prim, indices, ram);
        }
        let mut stores = Vec::new();
        if vs.stores {
            let vtex = self.textures(regs, &vs, ram);
            let env = Env { regs, ram, textures: &vtex };
            stores = self.pool.install(|| self::stores(&vs, &env, &indices.list(), reset(regs)));
        }
        self.pixels(regs, [vs, ps], prim, indices, ram);
        // Draws that wait, this one too, read what is there now.
        self.memory_changed(ram);
        self.stored.extend(stores);
        self.stored.iter().for_each(|s| s.write(ram));
    }

    fn pixels(&mut self, regs: &[u32], [vs, ps]: [Arc<Shader>; 2], prim: u32, indices: Indices, ram: &mut [u8]) {
        let mode = regs[reg::MODECONTROL] & 7;
        let color_only = mode == 4;
        let stores = color_only && ps.stores;
        let wants_pixels = mode == 6 || stores || self.writes(regs, color_only);
        if !wants_pixels {
            return;
        }
        let vtex = self.textures(regs, &vs, ram);
        if mode == 6 {
            let env = Env { regs, ram, textures: &vtex };
            let verts = shade_vertices(&vs, &env, &indices.list(), reset(regs));
            self.flush(ram);
            self.resolve(regs, &Window::new(regs), &verts, ram);
            return;
        }
        if !draws(prim) {
            self.note(format!("primitive type {prim}"));
            return;
        }
        let scissor = scissor(regs);
        if scissor[0] >= scissor[2] || scissor[1] >= scissor[3] {
            return;
        }
        let msaa = msaa(regs);
        let moves = color_only && ps.exports >> export::DEPTH & 1 != 0;
        let (mut colors, mut alpha_test, mut alpha_to_mask, mut late) = ([None; 4], None, false, moves);
        if color_only {
            colors = std::array::from_fn(|n| color_state(regs, n, msaa, ps.exports));
            let cc = regs[reg::COLORCONTROL];
            alpha_test = (cc & 8 != 0 && cc & 7 != 7).then_some((cc & 7, f32::from_bits(regs[reg::ALPHA_REF])));
            alpha_to_mask = cc & 16 != 0;
            late |= stores || ps.kills || alpha_test.is_some() || alpha_to_mask;
        }
        let ps = (late || colors.iter().any(Option::is_some)).then_some(ps);
        let ptex = ps.as_ref().map_or(Vec::new(), |ps| self.textures(regs, ps, ram));
        let mut kept = self.spare.pop().unwrap_or_else(|| vec![0; reg::SHADER_END]);
        for r in KEPT {
            kept[r.clone()].copy_from_slice(&regs[r]);
        }
        let s = Job {
            regs: kept,
            vs,
            vertex_textures: vtex,
            prim,
            indices,
            textures: ptex,
            interps: if ps.is_some() { (bits(regs[reg::PROGRAM_CNTL], 20, 4) as usize + 1).min(INTERPS) } else { 0 },
            ps,
            flat: !regs[reg::INTERPOLATOR_CNTL] & 0xFFFF,
            param_gen: (regs[reg::PROGRAM_CNTL] >> 18 & 1 != 0).then_some(bits(regs[reg::CONTEXT_MISC], 8, 8) as usize & 63),
            clip: scissor,
            msaa,
            depth: depth_state(regs, msaa),
            colors,
            alpha_test,
            alpha_to_mask,
            moves,
            late,
            stores,
            mixes: colors.iter().flatten().any(|c| !c.plain() || c.keep != 0),
        };
        let surfaces = [reg::SURFACE_INFO, reg::DEPTH_INFO, reg::COLOR_INFO[0], reg::COLOR_INFO[1], reg::COLOR_INFO[2], reg::COLOR_INFO[3]];
        let surfaces = surfaces.map(|r| regs[r]);
        if surfaces != self.surfaces || self.queue.len() >= 256 {
            self.flush(ram);
            self.surfaces = surfaces;
        }
        self.queue.push(s);
    }

    fn textures(&mut self, regs: &[u32], shader: &Shader, ram: &[u8]) -> Vec<Option<Arc<Image>>> {
        let mut out = vec![None; 32];
        for n in shader.textures() {
            let at = reg::FETCH + 6 * n as usize;
            out[n as usize] = self.image(&regs[at..at + 6], ram);
        }
        out
    }

    /// Can this draw change anything in embedded DRAM?
    fn writes(&self, regs: &[u32], color: bool) -> bool {
        color && regs[reg::COLOR_MASK] & 0xFFFF != 0 || regs[reg::DEPTHCONTROL] & 3 != 0
    }

    /// Rasterize the queued draws.
    pub fn flush(&mut self, ram: &[u8]) {
        let mut jobs = std::mem::take(&mut self.queue);
        let work: usize = jobs.iter().map(|s| s.indices.len()).sum();
        let shapes: Vec<Geometry> = if work < 64 {
            jobs.iter().map(|s| s.geometry(ram)).collect()
        } else {
            self.pool.install(|| jobs.par_iter().with_max_len(1).map(|s| s.geometry(ram)).collect())
        };
        let triangles = || shapes.iter().flat_map(|g| &g.parts).flat_map(|p| &p.triangles);
        let area = extent(triangles());
        // Tiles that are in one cell of one surface and in another cell of
        // another would be drawn to by two threads.
        let mut surfaces: Vec<Surface> = jobs.iter().flat_map(Job::surfaces).collect();
        surfaces.sort_unstable_by_key(|s| (s.base, s.words));
        surfaces.dedup_by_key(|s| (s.base, s.words));
        let shared = jobs.first().is_some_and(|s| s.overlaps(surfaces.into_iter(), area));
        let stored = Mutex::new(Vec::new());
        // Draw one cell, or everything.
        let draw = |cell: Option<[i32; 2]>| {
            let [x, y] = cell.map_or([0..i32::MAX, 0..i32::MAX], |c| [0, 1].map(|n| c[n] * CELL[n]..(c[n] + 1) * CELL[n]));
            let clip = [x.start, y.start, x.end, y.end];
            let mut w = Worker::default();
            for (s, g) in jobs.iter().zip(&shapes) {
                let mut ready = false;
                let env = Env { regs: &s.regs, ram, textures: &s.textures };
                for p in &g.parts {
                    for t in p.cell(cell) {
                        if let (false, Some(ps)) = (ready, &s.ps) {
                            // A shader that reads what it never wrote finds the
                            // same there in every run.
                            w.state.r = [Default::default(); 64];
                            w.state.out = Default::default();
                            if s.stores {
                                w.state.stores.get_or_insert_default();
                            }
                            w.state.prepare(ps, &env);
                        }
                        ready = true;
                        self.triangle(s, &env, g, p, t, &clip, &mut w);
                        if g.overlap {
                            self.shade(s, &env, &mut w, true);
                        }
                    }
                }
                self.shade(s, &env, &mut w, s.late);
            }
            self.passed.fetch_add(w.passed, Relaxed);
            if let Some(stores) = w.state.stores {
                stored.lock().unwrap().push((cell, stores));
            }
        };
        let pixels = |t: &Triangle| (t.bounds[2] - t.bounds[0]) as i64 * (t.bounds[3] - t.bounds[1]) as i64;
        let [columns, rows] = cells(area);
        let all: Vec<[i32; 2]> = rows.flat_map(|y| columns.clone().map(move |x| [x, y])).collect();
        if shared {
            draw(None);
        } else if all.len() < 2 || triangles().map(pixels).sum::<i64>() < 4096 {
            all.into_iter().for_each(|c| draw(Some(c)));
        } else {
            self.pool.install(|| all.into_par_iter().with_max_len(1).for_each(|c| draw(Some(c))));
        }
        // In an order that is the same in every run.
        let mut stored = stored.into_inner().unwrap();
        stored.sort_unstable_by_key(|s| s.0);
        self.stored.extend(stored.into_iter().flat_map(|s| s.1));
        self.spare.extend(jobs.drain(..).map(|s| s.regs));
        self.queue = jobs;
    }

    /// Rasterize the part of a triangle in a rectangle.
    #[allow(clippy::too_many_arguments)]
    fn triangle<'a>(&self, s: &Job, env: &Env, g: &'a Geometry, part: &'a Part, t: &'a Triangle, clip: &[i32; 4], w: &mut Worker<'a>) {
        let b = [t.bounds[0].max(clip[0]), t.bounds[1].max(clip[1]), t.bounds[2].min(clip[2]), t.bounds[3].min(clip[3])];
        let late = s.late || g.overlap;
        // Top edges and left edges own the samples that fall on them.
        let edges = t.edges.map(|(a, b, c)| (a * ONE, b * ONE, if a > 0 || a == 0 && b > 0 { c } else { c - 1 }));
        let samples = 1usize << (s.msaa.0 + s.msaa.1);
        // What each sample of a quad adds to the edge values at its first
        // pixel.
        let steps: [[Edge; 3]; 4] = std::array::from_fn(|n| {
            let (ox, oy) = g.offsets[n];
            std::array::from_fn(|e| {
                let (a, b, _) = edges[e];
                let first = t.edges[e].0 * ox + t.edges[e].1 * oy;
                Edge::new([first, first + a, first + b, first + a + b])
            })
        });
        let across = edges.map(|(a, ..)| Edge::new([2 * a; QUAD]));
        let depths: [[f64; 3]; 4] =
            std::array::from_fn(|n| if n < samples && s.depth.is_some() { t.depth(g.offsets[n]) } else { [0.0; 3] });
        let values = t.v.map(|n| g.values(part, n));
        // For wide triangles, how much the samples of a quad can add at most.
        let high = (b[2] - b[0] > 16).then(|| {
            let far = |v: i64, log: u32| v.max(0) + if log == 0 { 0 } else { v.abs() / 4 };
            edges.map(|(a, b, _)| far(a, s.msaa.0) + far(b, s.msaa.1))
        });
        for y in (b[1] & !1..b[3]).step_by(2) {
            // The quads of this row that every edge might let through.
            let (mut from, mut to) = ((b[0] >> 1) as i64, ((b[2] + 1) >> 1) as i64);
            for (&(a, b, c), high) in edges.iter().zip(high.iter().flatten()) {
                let room = b * y as i64 + c + high;
                match a.signum() {
                    1 => from = from.max(-room.div_euclid(2 * a)),
                    -1 => to = to.min(room.div_euclid(-2 * a) + 1),
                    _ if room < 0 => to = from,
                    _ => {}
                }
            }
            let mut at = edges.map(|(a, b, c)| Edge::new([2 * a * from + b * y as i64 + c; QUAD]));
            let rows = if y < b[1] { 0b1100 } else { 15 } & if y + 1 >= b[3] { 0b0011 } else { 15 };
            for x in from..to {
                let x = 2 * x as i32;
                let here = at;
                at = std::array::from_fn(|e| here[e].add(across[e]));
                let inside = rows & if x < b[0] { 0b1010 } else { 15 } & if x + 1 >= b[2] { 0b0101 } else { 15 };
                let mut cover = [0; 4];
                for n in 0..samples {
                    cover[n] = Edge::inside(std::array::from_fn(|e| here[e].add(steps[n][e]))) & inside;
                }
                if cover == [0; 4] {
                    continue;
                }
                if let Some(d) = s.depth.as_ref().filter(|d| !late || !g.overlap && !s.moves && !s.stores && d.settles()) {
                    let place = d.surface.quad(x as u32, y as u32, s.msaa);
                    for n in 0..samples {
                        if cover[n] != 0 {
                            let z = Plane::new(x, y, depths[n], t.inv);
                            cover[n] = self.depth_test(d, place(n), z, t.back, cover[n], !late);
                        }
                    }
                }
                if !late {
                    w.passed += u32::from_ne_bytes(cover).count_ones();
                }
                if cover == [0; 4] || s.ps.is_none() && !late {
                    continue;
                }
                if s.mixes && w.quads.iter().any(|q| (q.x, q.y) == (x, y)) {
                    self.shade(s, env, w, late);
                }
                w.quads.push(Quad { t, values, x, y, cover });
                if w.quads.len() == QUADS {
                    self.shade(s, env, w, late);
                }
            }
        }
    }

    /// Shade the pixels collected and merge them into the targets, after the
    /// depth test when they are `late` for it.
    fn shade(&self, s: &Job, env: &Env, w: &mut Worker, late: bool) {
        let Worker { state, quads, passed } = w;
        let Some(first) = quads.first() else { return };
        // The lanes of missing quads run along and are ignored.
        let quad: [&Quad; QUADS] = std::array::from_fn(|n| quads.get(n).unwrap_or(first));
        let live = ((1u32 << (QUAD * quads.len())) - 1) as Mask;
        let mut keep = live;
        if let Some(ps) = &s.ps {
            let w: [F; 3] = std::array::from_fn(|e| F::quads(quad.map(|q| q.t.weight(e, q.x, q.y))));
            let persp: [F; 3] = std::array::from_fn(|e| w[e] * F::quads(quad.map(|q| Plane::splat(q.t.rhw[e]))));
            let sum = F::splat(1.0) / (persp[0] + persp[1] + persp[2]);
            for n in 0..s.interps {
                let corner = |e: usize| F::spread(quad.map(|q| &q.values[e][n]));
                if s.flat >> n & 1 != 0 {
                    corner(0).iter().zip(&mut state.r[n]).for_each(|(v, r)| v.store(r));
                    continue;
                }
                let v = [corner(0), corner(1), corner(2)];
                for (c, r) in state.r[n].iter_mut().enumerate() {
                    ((v[0][c] * persp[0] + v[1][c] * persp[1] + v[2][c] * persp[2]) * sum).store(r);
                }
            }
            if let Some(n) = s.param_gen {
                let mut weight = [[0.0; LANES]; 2];
                w[1].store(&mut weight[0]);
                w[2].store(&mut weight[1]);
                for i in 0..LANES {
                    let (q, near, far) = (quad[i / QUAD], weight[0][i], weight[1][i]);
                    // Position with the facing and point flags in the signs.
                    let sign = |v: usize, minus: bool| if minus { -(v as f32) } else { v as f32 };
                    let st = match q.t.sprite {
                        0 => [0.0; 2],
                        1 => [near + far, far],
                        _ => [near, near + far],
                    };
                    let v = [sign(q.x as usize + (i & 1), q.t.back), sign(q.y as usize + (i >> 1 & 1), q.t.sprite != 0), st[0], st[1]];
                    state.r[n].iter_mut().zip(v).for_each(|(r, v)| r[i] = v);
                }
            }
            if s.stores {
                state.covered =
                    quads.iter().enumerate().fold(0, |m, (k, q)| m | (q.cover.iter().fold(0, |m, c| m | c) as Mask) << (QUAD * k));
            }
            state.run(ps, env, live);
            keep &= !state.killed;
            if let Some((func, r)) = s.alpha_test {
                keep &= lanes(|i| compare(func, state.out[0][3][i], r));
            }
        }
        let samples = 1usize << (s.msaa.0 + s.msaa.1);
        for n in 0..samples {
            let mut mask = keep & quads.iter().enumerate().fold(0, |m, (k, q)| m | (q.cover[n] as Mask) << (QUAD * k));
            if s.alpha_to_mask {
                mask &= lanes(|i| (state.out[0][3][i].clamp(0.0, 1.0) * samples as f32 + 0.5) as usize > n);
            }
            if mask == 0 {
                continue;
            }
            if late {
                if let Some(d) = &s.depth {
                    for (k, q) in quads.iter().enumerate() {
                        let z = if s.moves {
                            Plane::load(&state.depth.as_chunks().0[k])
                        } else {
                            Plane::new(q.x, q.y, q.t.depth(s.offsets()[n]), q.t.inv)
                        };
                        let at = d.surface.quad(q.x as u32, q.y as u32, s.msaa)(n);
                        let pass = self.depth_test(d, at, z, q.t.back, (mask >> (QUAD * k)) as u8 & 15, true);
                        mask &= !(15 << (QUAD * k)) | (pass as Mask) << (QUAD * k);
                    }
                }
                *passed += mask.count_ones();
            }
            for (c, out) in s.colors.iter().zip(&state.out) {
                let Some(c) = c else { continue };
                if c.format == 0 {
                    let mut at = [[0; QUAD]; QUADS];
                    for (at, q) in at.iter_mut().zip(quads.iter()) {
                        *at = c.surface.quad(q.x as u32, q.y as u32, s.msaa)(n);
                    }
                    self.blend_8888(c, at.as_flattened().try_into().unwrap(), mask, out);
                    continue;
                }
                for i in (0..LANES).filter(|i| mask >> i & 1 != 0) {
                    let q = quad[i / QUAD];
                    let x = ((q.x as u32 + (i as u32 & 1)) << s.msaa.0) + (n as u32 & ((1 << s.msaa.0) - 1));
                    let y = ((q.y as u32 + (i as u32 >> 1 & 1)) << s.msaa.1) + (n as u32 >> s.msaa.0);
                    self.blend(c, x, y, std::array::from_fn(|k| out[k][i] * c.scale));
                }
            }
        }
        quads.clear();
    }

    /// Test the pixels of `mask` at the places `at` and say which pass.
    fn depth_test(&self, d: &Depth, at: [u32; QUAD], z: Plane, back: bool, mask: u8, store: bool) -> u8 {
        let (new, pass) = d.test(Words::load(self.edram.gather(&at)), z, back);
        if store {
            self.edram.scatter(&at, mask as Mask, &new.store());
        }
        pass.bits() & mask
    }

    /// [`Self::blend`] for a batch of pixels in the most common format. The
    /// places in `at` are distinct if any of what was there matters.
    fn blend_8888(&self, c: &Color, at: &[u32; LANES], mask: Mask, src: &Reg) {
        if mask == 0 {
            return;
        }
        let scale = F::splat(c.scale);
        let s = src.each_ref().map(|v| F::clamp(F::load(v) * scale));
        let mut old = [0u32; LANES];
        let mut out = s;
        let plain = c.plain();
        if !plain || c.keep != 0 {
            old = self.edram.gather(at);
        }
        if !plain {
            let (one, nil) = (F::splat(1.0), F::splat(0.0));
            let d: [F; 4] = std::array::from_fn(|n| F::unorm8(&old, n as i32));
            let k = c.constant.map(|k| F::splat(k.clamp(0.0, 1.0)));
            for n in 0..4 {
                let b = if n == 3 { c.blend >> 16 } else { c.blend };
                let factor = |f: u32| match f {
                    1 => one,
                    4 => s[n],
                    5 => one - s[n],
                    6 => s[3],
                    7 => one - s[3],
                    8 => d[n],
                    9 => one - d[n],
                    10 => d[3],
                    11 => one - d[3],
                    12 => k[n],
                    13 => one - k[n],
                    14 => k[3],
                    15 => one - k[3],
                    16 if n == 3 => one,
                    16 => {
                        let room = one - d[3];
                        F::select(F::gt(room, s[3]), s[3], room)
                    }
                    _ => nil,
                };
                let (p, q) = (s[n] * factor(bits(b, 0, 5)), d[n] * factor(bits(b, 8, 5)));
                out[n] = match bits(b, 5, 3) {
                    1 => p - q,
                    2 => F::select(F::gt(d[n], s[n]), s[n], d[n]),
                    3 => F::select(F::gt(s[n], d[n]), s[n], d[n]),
                    4 => q - p,
                    _ => p + q,
                };
            }
        }
        let mut new = [0u32; LANES];
        for (n, v) in out.into_iter().enumerate() {
            v.put_unorm8(&mut new, n as i32);
        }
        if c.keep != 0 {
            new = simd::merge(&new, &old, c.keep as u32);
        }
        self.edram.scatter(at, mask, &new);
    }

    fn blend(&self, c: &Color, x: u32, y: u32, src: [f32; 4]) {
        let unit = |v: [f32; 4]| if target::normalized(c.format) { v.map(|x| x.clamp(0.0, 1.0)) } else { v };
        let mut out = unit(src);
        let mut old = 0;
        let plain = c.plain();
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
    fn resolve(&mut self, regs: &[u32], window: &Window, verts: &Vertices, ram: &mut [u8]) {
        let Some(Resolve {
            area: [x0, y0, x1, y1],
            msaa,
            command,
            picks,
            color,
            depth,
            float,
            format,
            number,
            dest,
            scale,
            swap,
            clear_color,
            clear_depth,
        }) = Resolve::new(regs, window, verts)
        else {
            return;
        };
        if command == 2 {
            self.note("resolve with constant one".into());
        }
        // A null copy reads the pixels without storing them; one that
        // clears is only there for the clear.
        if command < 2 || command == 3 && !clear_color && !clear_depth {
            let samples = 1u32 << (msaa.0 + msaa.1);
            let place = |x: i32, y: i32, n: u32| {
                let n = n % samples;
                (((x as u32) << msaa.0) + (n & ((1 << msaa.0) - 1)), ((y as u32) << msaa.1) + (n >> msaa.0))
            };
            let unknown = std::sync::atomic::AtomicBool::new(false);
            let memory = Memory(ram.as_mut_ptr(), ram.len());
            let row = |y: i32| -> u64 {
                let mut hash = y as u64;
                for x in x0..x1 {
                    let (value, size) = if let Some((surface, f)) = color {
                        let mut v = [0f32; 4];
                        for n in picks.clone() {
                            let (sx, sy) = place(x, y, n);
                            let s = target::load(f, self.edram.load(&surface, sx, sy));
                            for c in 0..4 {
                                v[c] += s[c] / picks.len() as f32;
                            }
                        }
                        // The gamma format is copied still encoded.
                        let mut v = if f == 1 { [format::to_gamma(v[0]), format::to_gamma(v[1]), format::to_gamma(v[2]), v[3]] } else { v };
                        v = v.map(|c| c * scale);
                        if swap {
                            v.swap(0, 2);
                        }
                        match format::export(format, number, v) {
                            Some(e) => e,
                            None => {
                                unknown.store(true, std::sync::atomic::Ordering::Relaxed);
                                return hash;
                            }
                        }
                    } else {
                        let (sx, sy) = place(x, y, picks.start);
                        let raw = self.edram.load(&depth, sx, sy) as u32;
                        if format == 36 {
                            let z = if float { format::half::from_20e4(raw >> 8) } else { (raw >> 8) as f32 / 0xFF_FFFF as f32 };
                            (z.to_bits() as u128, 4)
                        } else {
                            (raw as u128, 4)
                        }
                    };
                    if command != 3 {
                        // SAFETY: tiled addresses are distinct for distinct
                        // pixels, and pixels sharing a dword share a row, so
                        // no other row's task touches these bytes.
                        unsafe { dest.write(&memory, x as u32, y as u32, value, size) };
                    }
                    let v = value as u64 ^ (value >> 64) as u64;
                    hash = (hash ^ v).wrapping_mul(0x100_0000_01B3).rotate_left(23);
                }
                hash
            };
            let rows: Vec<u64> = self.pool.install(|| (y0..y1).into_par_iter().with_min_len(8).map(row).collect());
            self.hash = rows.iter().fold(self.hash, |h, v| (h ^ v).wrapping_mul(0x100_0000_01B3).rotate_left(23));
            self.epoch += 1;
            let unknown = unknown.into_inner();
            if unknown {
                self.note(format!("resolve to texture format {format}"));
            }
        }
        let fill = |s: &Surface, v: u64| {
            let (rows, columns) = ((y0 as u32) << msaa.1..(y1 as u32) << msaa.1, (x0 as u32) << msaa.0..(x1 as u32) << msaa.0);
            let rows = rows.into_par_iter().with_min_len(64);
            self.pool.install(|| rows.for_each(|y| self.edram.fill_row(s, columns.clone(), y, v)));
        };
        if let (true, Some((s, _))) = (clear_color, &color) {
            let hi = regs[reg::COLOR_CLEAR] as u64;
            fill(s, if s.words == 2 { hi << 32 | regs[reg::COLOR_CLEAR_LO] as u64 } else { hi });
        }
        if clear_depth {
            fill(&depth, regs[reg::DEPTH_CLEAR] as u64);
        }
    }
}

/// What the copy registers ask for.
pub(crate) struct Resolve {
    /// Left, top, right, bottom in pixels.
    pub area: [i32; 4],
    pub msaa: (u32, u32),
    /// 0 raw, 1 converted, 2 constant one, 3 nothing.
    pub command: u32,
    /// The samples to average.
    pub picks: std::ops::Range<u32>,
    /// Surface and format, unless depth is the source.
    pub color: Option<(Surface, u32)>,
    pub depth: Surface,
    pub float: bool,
    pub format: u8,
    /// See [`format::export`]. A raw copy can name a kind of number too, but it converts nothing.
    pub number: u32,
    pub dest: Dest,
    pub scale: f32,
    pub swap: bool,
    pub clear_color: bool,
    pub clear_depth: bool,
}

impl Resolve {
    /// None when it covers nothing.
    pub fn new(regs: &[u32], window: &Window, verts: &Vertices) -> Option<Resolve> {
        let points: Vec<Screen> = (0..3).filter_map(|n| verts.get(n)).map(|v| window.place(&v.pos)).collect();
        if points.len() < 3 {
            return None;
        }
        let span = |f: fn(&Screen) -> f64| {
            let v = points.iter().map(f);
            let lo = v.clone().fold(f64::MAX, f64::min);
            let hi = v.fold(f64::MIN, f64::max);
            (lo.ceil() as i32, hi.ceil() as i32)
        };
        let ((x0, x1), (y0, y1)) = (span(|p| p.x), span(|p| p.y));
        let c = scissor(regs);
        let area = [x0.max(c[0]), y0.max(c[1]), x1.min(c[2]), y1.min(c[3])];
        if area[0] >= area[2] || area[1] >= area[3] {
            return None;
        }
        let msaa = msaa(regs);
        let control = regs[reg::COPY_CONTROL];
        let info = regs[reg::COPY_DEST_INFO];
        let source = control & 7;
        let command = bits(control, 20, 2);
        let mut scale = (sbits(info, 16, 6) as f32).exp2();
        let color = (source < 4).then(|| {
            let ci = regs[reg::COLOR_INFO[source as usize]];
            let f = bits(ci, 16, 4);
            scale *= (-sbits(ci, 20, 6) as f32).exp2();
            (Surface::new(ci & 0xFFF, pitch(regs) << msaa.0, target::words(f), false), f)
        });
        Some(Resolve {
            area,
            msaa,
            command,
            picks: match bits(control, 4, 3) {
                n @ 0..=3 => n..n + 1,
                4 => 0..2,
                5 => 2..4,
                _ => 0..4,
            },
            color,
            depth: Surface::new(regs[reg::DEPTH_INFO] & 0xFFF, pitch(regs) << msaa.0, 1, true),
            float: regs[reg::DEPTH_INFO] >> 16 & 1 != 0,
            format: bits(info, 7, 6) as u8,
            number: if command == 1 { bits(info, 13, 3) } else { 0 },
            dest: Dest {
                base: regs[reg::COPY_DEST_BASE],
                pitch: regs[reg::COPY_DEST_PITCH] & 0x3FFF,
                height: bits(regs[reg::COPY_DEST_PITCH], 16, 14),
                volume: info & 8 != 0,
                slice: bits(info, 4, 3),
                endian: Endian::new(info & 7),
            },
            scale,
            swap: info >> 24 & 1 != 0,
            clear_color: control >> 8 & 1 != 0,
            clear_depth: control >> 9 & 1 != 0,
        })
    }
}

pub(crate) struct Dest {
    pub base: u32,
    pub pitch: u32,
    pub height: u32,
    pub volume: bool,
    pub slice: u32,
    pub endian: Endian,
}

/// Memory the rows of a resolve write to at the same time.
struct Memory(*mut u8, usize);
unsafe impl Sync for Memory {}

impl Dest {
    /// The address of a pixel of `size` bytes.
    pub fn at(&self, x: u32, y: u32, size: u32) -> usize {
        let log2 = size.trailing_zeros();
        let at = if self.volume { tiled_3d(x, y, self.slice, self.pitch, self.height, log2) } else { tiled_2d(x, y, self.pitch, log2) };
        (self.base.wrapping_add(at) & 0x1FFF_FFFF) as usize
    }

    /// # Safety
    /// No other thread may touch the dwords the pixel lies in.
    unsafe fn write(&self, ram: &Memory, x: u32, y: u32, value: u128, size: u32) {
        let at = self.at(x, y, size);
        let n = size as usize;
        let (start, len) = (at & !3, n.max(4));
        if start + len > ram.1 {
            return;
        }
        // SAFETY: in bounds as just checked; exclusive by the contract.
        let mem = unsafe { std::slice::from_raw_parts_mut(ram.0.add(start), len) };
        self.endian.put(mem, at & 3, &value.to_le_bytes()[..n]);
    }
}

pub(crate) fn pitch(regs: &[u32]) -> u32 {
    regs[reg::SURFACE_INFO] & 0x3FFF
}

/// log2 of the samples per pixel in x and y.
pub(crate) fn msaa(regs: &[u32]) -> (u32, u32) {
    match bits(regs[reg::SURFACE_INFO], 16, 2) {
        0 => (0, 0),
        1 => (0, 1),
        _ => (1, 1),
    }
}

/// Pixel bounds: left, top, right, bottom (the last two exclusive).
pub(crate) fn scissor(regs: &[u32]) -> [i32; 4] {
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
    (write != 0).then(|| Color {
        surface: Surface::new(info & 0xFFF, pitch(regs) << msaa.0, target::words(format), false),
        format,
        keep: all & !write,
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

/// Run the vertex shader once per distinct index, for positions only.
pub(crate) fn shade_vertices(vs: &Shader, env: &Env, list: &[u32], reset: Option<u32>) -> Vertices {
    Vertices::new(vs, env, list, reset, 0)
}

fn shade_group(s: &mut State, vs: &Shader, env: &Env, numbers: &[u32]) {
    s.r = [Default::default(); 64];
    s.out = Default::default();
    s.position = [[0.0; LANES], [0.0; LANES], [0.0; LANES], [1.0; LANES]];
    s.misc = Default::default();
    for (i, &n) in numbers.iter().enumerate() {
        s.r[0][0][i] = (n.wrapping_add(env.regs[reg::INDX_OFFSET]) & 0xFF_FFFF) as f32;
    }
    s.run(vs, env, ((1u32 << numbers.len()) - 1) as Mask);
}

fn stores(vs: &Shader, env: &Env, list: &[u32], reset: Option<u32>) -> Vec<Store> {
    let numbers = distinct(list, reset).0;
    let block = |numbers: &[u32]| {
        let mut s = Box::<State>::default();
        s.stores = Some(Vec::new());
        s.prepare(vs, env);
        numbers.chunks(LANES).for_each(|group| shade_group(&mut s, vs, env, group));
        s.stores.take().unwrap()
    };
    numbers.par_chunks(32 * LANES).with_max_len(1).flat_map_iter(block).collect()
}

/// The distinct indices of a draw in order, and [`Vertices::places`].
pub(crate) fn distinct(list: &[u32], reset: Option<u32>) -> (Vec<u32>, Vec<u32>) {
    let used = || list.iter().copied().filter(|&i| Some(i) != reset);
    let (Some(first), Some(last)) = (used().min(), used().max()) else { return Default::default() };
    let span = (last - first) as usize;
    if span > 4 * list.len() + 1024 {
        let mut numbers: Vec<u32> = used().collect();
        numbers.sort_unstable();
        numbers.dedup();
        return (numbers, Vec::new());
    }
    let mut places = vec![0; span + 1];
    used().for_each(|i| places[(i - first) as usize] = 1);
    let mut numbers = Vec::with_capacity(list.len().min(span + 1));
    for (i, p) in (first..=last).zip(&mut places) {
        if *p != 0 {
            *p = numbers.len() as u32;
            numbers.push(i);
        }
    }
    (numbers, places)
}

impl Vertices {
    fn new(vs: &Shader, env: &Env, list: &[u32], reset: Option<u32>, width: usize) -> Vertices {
        /// Vertices one thread shades at a time.
        const BLOCK: usize = 32 * LANES;
        /// Vertex numbers, and where their positions and values go.
        type Block<'a> = ((&'a [u32], &'a mut [Position]), &'a mut [[f32; 4]]);
        let (numbers, places) = distinct(list, reset);
        let mut positions = vec![Position::default(); numbers.len()];
        // Never empty blocks, so that they pair up with the positions.
        let each = width.max(1);
        let mut values = vec![[0.0; 4]; numbers.len() * each];
        let shade = |((numbers, positions), values): Block| {
            let mut s = Box::new(State::default());
            s.prepare(vs, env);
            let groups = numbers.chunks(LANES).zip(positions.chunks_mut(LANES)).zip(values.chunks_mut(LANES * each));
            for ((group, positions), values) in groups {
                shade_group(&mut s, vs, env, group);
                for (i, p) in positions.iter_mut().enumerate() {
                    p.pos = std::array::from_fn(|c| s.position[c][i]);
                    p.size = if vs.exports >> export::POINT_SIZE & 1 != 0 { s.misc[0][i] } else { -1.0 };
                    for (v, out) in values[i * each..][..width].iter_mut().zip(&s.out) {
                        *v = std::array::from_fn(|c| out[c][i]);
                    }
                }
            }
        };
        if numbers.len() <= BLOCK {
            shade(((&numbers, &mut positions), &mut values));
        } else {
            let blocks = numbers.par_chunks(BLOCK).zip(positions.par_chunks_mut(BLOCK)).zip(values.par_chunks_mut(BLOCK * each));
            blocks.with_max_len(1).for_each(shade);
        }
        Vertices { numbers, places, positions, values, width: each }
    }
}

impl Geometry {
    /// The interpolators of a corner.
    fn values<'a>(&'a self, part: &'a Part, corner: u32) -> &'a [[f32; 4]] {
        let (v, n) = (&self.vertices, corner as usize);
        match n.checked_sub(v.positions.len()) {
            None => &v.values[n * v.width..][..v.width],
            Some(n) => &part.values[n * v.width..][..v.width],
        }
    }
}

impl Job {
    /// Shade the vertices and set up the triangles that can be seen.
    fn geometry(&self, ram: &[u8]) -> Geometry {
        /// Primitives one thread works on at a time.
        const BLOCK: usize = 1024;
        let reset = reset(&self.regs);
        let list = self.indices.list();
        let env = Env { regs: &self.regs, ram, textures: &self.vertex_textures };
        let vertices = Vertices::new(&self.vs, &env, &list, reset, self.interps);
        let prims = assemble(self.prim, &list, reset).unwrap_or_default();
        let window = Window::new(&self.regs);
        // Clipping needs a real w; pre-transformed vertices skip it.
        let clip = window.clip && window.w_plain && !window.xy_divided;
        let place = |p: &Position| (window.place(&p.pos), if clip { window.outside(&p.pos, &self.regs) } else { 0 });
        let placed: Vec<(Screen, u32)> = vertices.positions.iter().map(place).collect();
        let part = |prims: &[[u32; 3]]| window.triangles(self, prims, &vertices, &placed);
        let parts: Vec<Part> =
            if prims.len() <= BLOCK { vec![part(&prims)] } else { prims.par_chunks(BLOCK).with_max_len(1).map(part).collect() };
        let area = extent(parts.iter().flat_map(|p| &p.triangles));
        Geometry { overlap: self.overlaps(self.surfaces(), area), offsets: self.offsets(), vertices, parts }
    }
}

/// Split the index list into primitives of 1, 2 or 3 vertices. None for
/// types that are not implemented.
pub(crate) fn assemble(prim: u32, list: &[u32], reset: Option<u32>) -> Option<Vec<[u32; 3]>> {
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

/// Whether there is anything to see of a primitive type. Not of patches, which
/// have factors to divide them by where others have indices.
pub fn draws(prim: u32) -> bool {
    assemble(prim, &[], None).is_some()
}

/// Clip space to window space.
pub(crate) struct Window {
    pub scale: [f32; 3],
    pub offset: [f32; 3],
    /// The shader already divided xy, z by w.
    pub xy_divided: bool,
    pub z_divided: bool,
    /// The shader exports w rather than 1/w.
    pub w_plain: bool,
    pub clip: bool,
    pub half: f32,
    pub shift: (i32, i32),
}

/// What is added to the depth of a polygon: a factor of its slope and a
/// constant.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Offset {
    pub slope: f32,
    pub constant: f32,
}

impl Offset {
    /// For front faces, back faces and shapes that are not polygons.
    pub fn new(regs: &[u32]) -> [Offset; 3] {
        [(11, 0), (12, 2), (13, 0)].map(|(bit, at)| {
            if bits(regs[reg::SC_MODE_CNTL], bit, 1) == 0 {
                return Offset::default();
            }
            let f = |n: usize| f32::from_bits(regs[reg::POLY_OFFSET + at + n]);
            Offset { slope: f(0) / 16.0, constant: f(1) }
        })
    }

    fn apply(&self, t: &mut [Screen; 3]) {
        if *self == Offset::default() {
            return;
        }
        let [a, b, c] = &*t;
        let (bx, by, bz) = (b.x - a.x, b.y - a.y, (b.z - a.z) as f64);
        let (cx, cy, cz) = (c.x - a.x, c.y - a.y, (c.z - a.z) as f64);
        let area = bx * cy - cx * by;
        if area == 0.0 {
            return;
        }
        let slope = (bz * cy - cz * by).abs().max((bx * cz - cx * bz).abs()) / area.abs();
        let add = self.slope * slope as f32 + self.constant;
        for v in t {
            v.z += add;
        }
    }
}

const PLANES: usize = 13;

impl Window {
    pub fn new(regs: &[u32]) -> Window {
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
    fn place(&self, pos: &[f32; 4]) -> Screen {
        let rhw = self.rhw(pos[3]);
        let xy = if self.xy_divided { 1.0 } else { rhw };
        let z = if self.z_divided { 1.0 } else { rhw };
        // Dividing by a w of 0 leaves a 0 and takes everything else as far as
        // it goes: Halo: Reach fills a whole surface with such a rectangle.
        let at = |n: usize, m: f32| if pos[n] == 0.0 { self.offset[n] } else { pos[n] * m * self.scale[n] + self.offset[n] };
        let fix = |v: f32| if v.is_nan() { 0.0 } else { v.clamp(-65536.0, 65536.0) };
        Screen {
            x: (fix(at(0, xy)) - self.half) as f64 + self.shift.0 as f64,
            y: (fix(at(1, xy)) - self.half) as f64 + self.shift.1 as f64,
            z: fix(at(2, z)),
            rhw: if rhw.is_finite() { rhw } else { 1.0 },
        }
    }

    /// The pixels rectangles with these corners can touch: left, top, right,
    /// bottom. None if that is hard to tell.
    pub fn reach(&self, prims: &[[u32; 3]], verts: &Vertices) -> Option<[i32; 4]> {
        let mut points: Vec<(f64, f64)> = Vec::with_capacity(4 * prims.len());
        for p in prims {
            let mut v = [(0.0, 0.0); 3];
            for (v, n) in v.iter_mut().zip(p) {
                let pos = verts.get(*n)?.pos;
                if !pos.iter().all(|c| c.is_finite()) {
                    return None;
                }
                let s = self.place(&pos);
                *v = (s.x, s.y);
            }
            let len = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).powi(2) + (a.1 - b.1).powi(2);
            let d = [len(v[1], v[2]), len(v[2], v[0]), len(v[0], v[1])];
            let longest = d.into_iter().fold(0.0, f64::max);
            points.extend(v);
            // The fourth corner mirrors the one opposite the longest side.
            // Which one that is may be a matter of rounding.
            for k in (0..3).filter(|&k| d[k] >= 0.99 * longest) {
                let (a, b) = (v[(k + 1) % 3], v[(k + 2) % 3]);
                points.push((a.0 + b.0 - v[k].0, a.1 + b.1 - v[k].1));
            }
        }
        // Samples are at least an eighth of a pixel away from its edges, and
        // half of that is left for rounding.
        const NEAR: f64 = 0.5 - 1.0 / 16.0;
        let min = |f: fn(&(f64, f64)) -> f64| (points.iter().map(f).fold(f64::MAX, f64::min) - NEAR).ceil() as i32;
        let max = |f: fn(&(f64, f64)) -> f64| (points.iter().map(f).fold(f64::MIN, f64::max) + NEAR).floor() as i32 + 1;
        Some([min(|p| p.0), min(|p| p.1), max(|p| p.0), max(|p| p.1)])
    }

    /// How far a position is inside of a plane: the view volume (and w > 0),
    /// then those the game has set.
    fn inside(&self, plane: usize, p: &[f32; 4], regs: &[u32]) -> f32 {
        // The guard band keeps window coordinates in the exact range.
        let guard = 16.0;
        match plane {
            0 => p[3] - 1e-6,
            1 if regs[reg::CLIP_CNTL] >> 19 & 1 == 0 => p[2] + p[3],
            1 => p[2],
            2 => p[3] - p[2],
            3 => guard * p[3] - p[0],
            4 => guard * p[3] + p[0],
            5 => guard * p[3] - p[1],
            6 => guard * p[3] + p[1],
            _ => {
                let n = plane - 7;
                let on = regs[reg::CLIP_CNTL] >> n & 1 != 0;
                if on { (0..4).map(|c| p[c] * f32::from_bits(regs[reg::USER_CLIP + 4 * n + c])).sum() } else { 1.0 }
            }
        }
    }

    /// The planes a position is not inside of, a bit each.
    fn outside(&self, p: &[f32; 4], regs: &[u32]) -> u32 {
        let planes = if regs[reg::CLIP_CNTL] & 63 == 0 { 7 } else { PLANES };
        let out = |v: f32| v < 0.0 || v.is_nan();
        (0..planes).filter(|&n| out(self.inside(n, p, regs))).fold(0, |m, n| m | 1 << n)
    }

    /// Clip a polygon against every plane.
    fn clip(&self, tri: [Vertex; 3], regs: &[u32]) -> Vec<Vertex> {
        let mut poly = tri.to_vec();
        for n in 0..PLANES {
            let f = |p: &[f32; 4]| self.inside(n, p, regs);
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

    fn triangles(&self, job: &Job, prims: &[[u32; 3]], verts: &Vertices, placed: &[(Screen, u32)]) -> Part {
        let (regs, width) = (&job.regs[..], verts.width);
        let mode = regs[reg::SC_MODE_CNTL];
        let (cull_front, cull_back, cw_front) = (mode & 1 != 0, mode & 2 != 0, mode & 4 != 0);
        let mut out = Part { triangles: Vec::with_capacity(prims.len()), ..Default::default() };
        let offsets = Offset::new(regs);
        let mut add = |c: [(Screen, u32); 3], kind: usize, sprite: u8| {
            let mut s = c.map(|c| c.0);
            offsets[kind].apply(&mut s);
            out.triangles.extend(Triangle::new(&s, c.map(|c| c.1), kind == 1, sprite, &job.clip));
        };
        let mut corners: Vec<(Screen, u32)> = Vec::new();
        for p in prims {
            let at = p.map(|i| verts.place(i));
            let v = at.map(|n| (placed[n].0, n as u32));
            corners.clear();
            // The first plane that cuts something off: nothing is left when
            // all corners are outside of it.
            let out_of = at.map(|n| placed[n].1);
            let cut = out_of[0] | out_of[1] | out_of[2];
            if matches!(job.prim, 1 | 8) || cut == 0 {
                corners.extend(v);
            } else if out_of[0] & out_of[1] & out_of[2] & cut & cut.wrapping_neg() == 0 {
                let whole = at.map(|n| {
                    let mut v = Vertex { pos: verts.positions[n].pos, v: [[0.0; 4]; INTERPS] };
                    v.v[..width].copy_from_slice(&verts.values[n * width..][..width]);
                    v
                });
                for v in self.clip(whole, regs) {
                    corners.push((self.place(&v.pos), (verts.positions.len() + out.values.len() / width) as u32));
                    out.values.extend(&v.v[..width]);
                }
            }
            match job.prim {
                1 => {
                    let (s, n) = v[0];
                    let size = verts.positions[at[0]].size;
                    let (h, w) = (regs[reg::POINT_SIZE] & 0xFFFF, regs[reg::POINT_SIZE] >> 16);
                    let (hw, hh) = if size >= 0.0 { (size / 2.0, size / 2.0) } else { (w as f32 / 16.0, h as f32 / 16.0) };
                    let corner = |x: f32, y: f32| (Screen { x: s.x + (x * hw) as f64, y: s.y + (y * hh) as f64, ..s }, n);
                    let c = [corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)];
                    add([c[0], c[1], c[2]], 2, 1);
                    add([c[0], c[2], c[3]], 2, 2);
                }
                2 | 3 | 12 => {
                    let [a, b, ..] = corners[..] else { continue };
                    let half = ((regs[reg::LINE_CNTL] & 0xFFFF).max(8) as f64) / 16.0;
                    // Widen across the minor axis.
                    let (dx, dy) = if (b.0.x - a.0.x).abs() >= (b.0.y - a.0.y).abs() { (0.0, half) } else { (half, 0.0) };
                    let mv = |(s, n): (Screen, u32), k: f64| (Screen { x: s.x + k * dx, y: s.y + k * dy, ..s }, n);
                    let c = [mv(a, -1.0), mv(b, -1.0), mv(b, 1.0), mv(a, 1.0)];
                    add([c[0], c[1], c[2]], 2, 0);
                    add([c[0], c[2], c[3]], 2, 0);
                }
                8 => {
                    // The fourth corner mirrors the one opposite the
                    // longest side.
                    let len = |(a, _): (Screen, u32), (b, _): (Screen, u32)| (a.x - b.x).powi(2) + (a.y - b.y).powi(2);
                    let d = [len(v[1], v[2]), len(v[2], v[0]), len(v[0], v[1])];
                    let k = (0..3).max_by(|&a, &b| d[a].total_cmp(&d[b])).unwrap();
                    let c = [v[k], v[(k + 1) % 3], v[(k + 2) % 3]];
                    let (o, a, b) = (c[0].0, c[1].0, c[2].0);
                    let fourth = Screen { x: a.x + b.x - o.x, y: a.y + b.y - o.y, z: a.z + b.z - o.z, rhw: a.rhw + b.rhw - o.rhw };
                    let n = (verts.positions.len() + out.values.len() / width) as u32;
                    let [o, a, b] = c.map(|c| &verts.values[c.1 as usize * width..][..width]);
                    out.values.extend((0..width).map(|n| -> [f32; 4] { std::array::from_fn(|c| a[n][c] + b[n][c] - o[n][c]) }));
                    add(c, 2, 0);
                    add([(fourth, n), c[2], c[1]], 2, 0);
                }
                _ => {
                    for i in 2..corners.len() {
                        let t = [corners[0], corners[i - 1], corners[i]];
                        let [a, b, c] = t.map(|c| c.0);
                        // Positive area is clockwise with y pointing down.
                        let area = (b.x - a.x) * (c.y - a.y) - (c.x - a.x) * (b.y - a.y);
                        let back = (area > 0.0) != cw_front;
                        if !(back && cull_back || !back && cull_front) {
                            add(t, back as usize, 0);
                        }
                    }
                }
            }
        }
        out.sort();
        out
    }
}

/// Steps in a pixel that corners snap to. The arithmetic after that is exact.
const ONE: i64 = 256;

impl Triangle {
    /// None when it touches no pixel of the clip rectangle.
    fn new(s: &[Screen; 3], v: [u32; 3], back: bool, sprite: u8, clip: &[i32; 4]) -> Option<Triangle> {
        let bounds = bounds(s, clip)?;
        let p = s.map(|v| ((v.x * ONE as f64).round() as i64, (v.y * ONE as f64).round() as i64));
        let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
        if area == 0 {
            return None;
        }
        let sign = area.signum();
        let edges = std::array::from_fn(|n| {
            let (q, r) = (p[(n + 1) % 3], p[(n + 2) % 3]);
            let (dx, dy) = ((r.0 - q.0) * sign, (r.1 - q.1) * sign);
            (-dy, dx, dy * q.0 - dx * q.1)
        });
        Some(Triangle { edges, inv: 1.0 / area.abs() as f64, z: s.map(|v| v.z), rhw: s.map(|v| v.rhw), v, bounds, back, sprite })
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

xe_state::state!(Renderer { edram, hash, passed } skip { shaders, images, queue, spare, surfaces, epoch, stored, pool, notes });
