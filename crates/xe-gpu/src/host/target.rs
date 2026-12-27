//! Render targets on the host, as caches of EDRAM tiles.
//!
//! The EDRAM buffer holds the bits. A target is a host texture of the
//! format the guest draws in; the tiles drawn to stay there until someone
//! needs their bits: a resolve, or a target that sees the same tiles in
//! another layout or format. Games rely on that (clearing colour through a
//! depth surface, say), and going through the bits gets all cases right.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, LazyLock};

use wgpu::*;

use super::back::{Core, compute_with, group, module, texture_view};
use crate::edram::{Surface, TILES};

const N: usize = TILES as usize;
type Tiles = [bool; N];

/// How the guest lays a surface out. Depth surfaces have format 64, or 65
/// for float depth.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    pub base: u32,
    /// The surface pitch in pixels.
    pub width: u32,
    /// log2 samples in x and y.
    pub msaa: (u32, u32),
    pub format: u32,
}

pub const DEPTH: u32 = 64;

impl Key {
    pub fn new(base: u32, width: u32, msaa: (u32, u32), format: u32) -> Key {
        // Two formats have a second number.
        let format = match format {
            10 => 2,
            12 => 3,
            f => f,
        };
        Key { base, width, msaa, format }
    }

    pub fn surface(&self) -> Surface {
        let words = if self.depth() { 1 } else { crate::format::target::words(self.format) };
        Surface::new(self.base, self.width << self.msaa.0, words, self.depth())
    }

    pub fn depth(&self) -> bool {
        self.format >= DEPTH
    }

    /// What to load one after the other: colour or depth as 0, and stencil,
    /// which has to go in bit by bit.
    fn bits(&self) -> &'static [u32] {
        if self.depth() { &[0, 1, 2, 4, 8, 16, 32, 64, 128] } else { &[0] }
    }

    pub fn samples(&self) -> u32 {
        1 << (self.msaa.0 + self.msaa.1)
    }

    pub fn host(&self) -> TextureFormat {
        match self.format {
            0 => TextureFormat::Rgba8Unorm,
            // Linear, with the 10 bits the gamma curve has at its steepest.
            1 => TextureFormat::Rgba16Unorm,
            2 => TextureFormat::Rgb10a2Unorm,
            // Tradeoff for 3 (7e3 float with 2 bits of alpha): blends see
            // values below 0, above 31.875 and finer alpha than the guest
            // keeps, until the tile is stored.
            3 | 7 => TextureFormat::Rgba16Float,
            4 | 15 => TextureFormat::Rg32Float,
            6 => TextureFormat::Rg16Float,
            14 => TextureFormat::R32Float,
            DEPTH => TextureFormat::Depth24PlusStencil8,
            65 => TextureFormat::Depth32FloatStencil8,
            _ => TextureFormat::Rgba32Float,
        }
    }

    /// The size of the host texture. The same for all surfaces a draw can
    /// use together.
    pub fn size(&self) -> (u32, u32) {
        let across = (self.width << self.msaa.0).div_ceil(80).max(1);
        let rows = (TILES / across).max(1) * 16;
        (across * 80 >> self.msaa.0, (rows >> self.msaa.1).min(8192))
    }

    /// The rows of tiles that pixel rows `y` lie in.
    fn rows(&self, y: (u32, u32)) -> std::ops::Range<u32> {
        let y = (y.0 << self.msaa.1, (y.1 << self.msaa.1).min(self.size().1 << self.msaa.1));
        y.0 / 16..y.1.div_ceil(16)
    }

    fn tiles(&self, rows: std::ops::Range<u32>) -> impl Iterator<Item = usize> {
        let s = self.surface();
        let n = (rows.len() as u32 * s.pitch).min(TILES);
        (0..n).map(move |t| ((s.base + rows.start * s.pitch + t) % TILES) as usize)
    }
}

struct Target {
    key: Key,
    view: TextureView,
    /// Views to read it by: colour, or depth and stencil.
    read: Vec<TextureView>,
    /// Tiles whose content is as new as anywhere.
    valid: Box<Tiles>,
    /// Which end depth has that is not exact, see [`Targets::acquire`].
    high: bool,
}

pub struct Targets {
    list: Vec<Target>,
    /// The target that has the only copy of a tile. None: the buffer has it.
    owner: Box<[Option<usize>; N]>,
    /// Targets that own every tile of these tile rows, so that most draws need
    /// not look at any.
    held: Vec<(usize, Range<u32>)>,
    /// Tiles that nothing but float depth and clears wrote to.
    exact: Box<Tiles>,
    layout: BindGroupLayout,
    /// By whether it is depth, and the samples.
    stores: HashMap<(bool, u32), (BindGroupLayout, Soon<ComputePipeline>)>,
    /// By format, samples and stencil bit.
    loads: HashMap<(TextureFormat, u32, u32), Soon<RenderPipeline>>,
}

/// Built by whoever gets to it first: a thread that goes through all, or the
/// one that needs it.
type Soon<T> = Arc<LazyLock<T, Box<dyn FnOnce() -> T + Send>>>;

fn soon<T>(build: impl FnOnce() -> T + Send + 'static) -> Soon<T> {
    Arc::new(LazyLock::new(Box::new(build)))
}

const BUILDERS: usize = 4;

/// Uniform words of a surface (struct Surface in formats.wgsl).
pub fn surface_words(key: &Key) -> [u32; 8] {
    let s = key.surface();
    [s.base, s.pitch, s.words, s.depth as u32, key.format & 63, key.msaa.0, key.msaa.1, s.pitch * 80 / s.words]
}

fn transfer(key: &Key, rows: &std::ops::Range<u32>, bit: u32, tiles: &Tiles) -> Vec<u32> {
    let mut w = surface_words(key).to_vec();
    w.extend([rows.start * 16 >> key.msaa.1, key.size().0, bit, (key.format == DEPTH + 1) as u32]);
    w.extend(tiles.chunks(32).map(|c| c.iter().enumerate().fold(0, |m, (n, &t)| m | (t as u32) << n)));
    w
}

impl Targets {
    pub fn new(d: &Device) -> Self {
        let layout = load_layout(d);
        let (mut stores, mut loads) = (HashMap::new(), HashMap::new());
        let mut all: Vec<Box<dyn FnOnce() + Send>> = Vec::new();
        for (depth, multi) in [(false, false), (true, false), (false, true), (true, true)] {
            let device = d.clone();
            let shader = soon(move || module(&device, &source(store_name(depth), "read_write", multi)));
            for samples in if multi { &[2, 4][..] } else { &[1] } {
                let (d, shader, layout) = (d.clone(), shader.clone(), store_layout(d, depth, multi));
                let theirs = layout.clone();
                let p = soon(move || compute_with(&d, &theirs, &shader, store_name(depth)));
                stores.insert((depth, *samples), (layout, p.clone()));
                all.push(Box::new(move || {
                    LazyLock::force(&p);
                }));
            }
        }
        let device = d.clone();
        let shader = soon(move || module(&device, &source("load", "read", false)));
        for format in [DEPTH, 0, 2, 3, DEPTH + 1, 1, 4, 5, 6, 14] {
            for msaa in [(0, 0), (0, 1), (1, 1)] {
                let key = Key::new(0, 80, msaa, format);
                for &bit in key.bits() {
                    let (d, shader, layout) = (d.clone(), shader.clone(), layout.clone());
                    let p = soon(move || load_pipeline(&d, &layout, &shader, &key, bit));
                    loads.insert((key.host(), key.samples(), bit), p.clone());
                    all.push(Box::new(move || {
                        LazyLock::force(&p);
                    }));
                }
            }
        }
        let all = Arc::new(std::sync::Mutex::new(all.into_iter()));
        for _ in 0..BUILDERS {
            let all = all.clone();
            let work = move || {
                loop {
                    let next = all.lock().unwrap().next();
                    let Some(build) = next else { return };
                    build();
                }
            };
            // Without the thread they are built when they are used.
            let _ = std::thread::Builder::new().name("shaders".into()).spawn(work);
        }
        Targets { list: Vec::new(), owner: Box::new([None; N]), held: Vec::new(), exact: Box::new([false; N]), layout, stores, loads }
    }

    pub fn view(&self, n: usize) -> &TextureView {
        &self.list[n].view
    }

    /// Everything the targets hold is out of date.
    pub fn forget(&mut self) {
        self.owner.fill(None);
        self.held.clear();
        self.exact.fill(false);
        self.list.iter_mut().for_each(|t| t.valid.fill(false));
    }

    /// Get the target of a surface ready to draw to pixel rows `y`, which it
    /// then has the only copy of. Depth of which only the bits are left comes
    /// as the lowest value that rounds to them, or the highest if `high`. None
    /// if that makes no difference.
    pub fn acquire(&mut self, f: &mut Core, key: Key, y: (u32, u32), high: Option<bool>) -> usize {
        let high = high.filter(|_| key.format == DEPTH + 1);
        let rows = key.rows(y);
        let holds = |h: &&(usize, Range<u32>)| {
            let t = &self.list[h.0];
            t.key == key && h.1.start <= rows.start && rows.end <= h.1.end && high.is_none_or(|high| high == t.high)
        };
        if let Some(h) = self.held.iter().find(holds) {
            return h.0;
        }
        let me = self.list.iter().position(|t| t.key == key).unwrap_or_else(|| self.create(f, key));
        if let Some(high) = high.filter(|&high| high != self.list[me].high) {
            // What was loaded has the wrong end, and goes back for the other.
            let other: Vec<bool> = self.list[me].valid.iter().zip(self.exact.iter()).map(|(valid, exact)| *valid && !exact).collect();
            self.store(f, |t| other[t]);
            let t = &mut self.list[me];
            t.high = high;
            t.valid.iter_mut().zip(other).for_each(|(valid, other)| *valid &= !other);
        }
        let mut missing = Box::new([false; N]);
        let mut any = false;
        for t in key.tiles(rows.clone()) {
            missing[t] = !self.list[me].valid[t];
            any |= missing[t];
        }
        if any {
            self.store(f, |t| missing[t]);
            self.load(f, me, &rows, &missing);
        }
        for t in key.tiles(rows.clone()) {
            if self.owner[t] != Some(me) {
                self.owner[t] = Some(me);
                self.list.iter_mut().for_each(|o| o.valid[t] = false);
                self.held.clear();
            }
            self.list[me].valid[t] = true;
        }
        self.held.retain(|h| h.0 != me);
        self.held.push((me, rows));
        me
    }

    /// Bring the EDRAM buffer up to date for pixel rows `y` of a surface.
    pub fn flush(&mut self, f: &mut Core, key: Key, y: (u32, u32)) {
        let mut want = Box::new([false; N]);
        key.tiles(key.rows(y)).for_each(|t| want[t] = true);
        self.store(f, |t| want[t]);
    }

    /// As [`Targets::flush`], for changing the buffer there. `clear`: these
    /// rows get cleared over all their width.
    pub fn replace(&mut self, f: &mut Core, key: Key, y: (u32, u32), clear: bool) {
        self.flush(f, key, y);
        // What is left of the last tiles is past the end of the picture.
        let whole = clear && (y.0 << key.msaa.1).is_multiple_of(16);
        for t in key.tiles(key.rows(y)) {
            self.exact[t] |= whole;
            self.list.iter_mut().for_each(|o| o.valid[t] = false);
        }
    }

    /// Bring all of the EDRAM buffer up to date.
    pub fn flush_all(&mut self, f: &mut Core) {
        self.store(f, |_| true);
    }

    fn create(&mut self, f: &mut Core, key: Key) -> usize {
        // Surfaces nobody has tiles in any more make room.
        if self.list.len() >= 48
            && let Some(n) = (0..self.list.len()).find(|&n| !self.owner.contains(&Some(n)))
        {
            self.list[n] = Self::build(f, key);
            return n;
        }
        self.list.push(Self::build(f, key));
        self.list.len() - 1
    }

    fn build(f: &mut Core, key: Key) -> Target {
        let (width, height) = key.size();
        let texture = f.card.device.create_texture(&TextureDescriptor {
            label: Some("target"),
            size: Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: key.samples(),
            dimension: TextureDimension::D2,
            format: key.host(),
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        });
        let part = |aspect| texture.create_view(&TextureViewDescriptor { aspect, ..Default::default() });
        let read = if key.depth() {
            vec![part(TextureAspect::DepthOnly), part(TextureAspect::StencilOnly)]
        } else {
            vec![part(TextureAspect::All)]
        };
        Target { key, view: part(TextureAspect::All), read, valid: Box::new([false; N]), high: false }
    }

    /// Copy the tiles `want` names to the buffer from the targets that own
    /// them.
    fn store(&mut self, f: &mut Core, want: impl Fn(usize) -> bool) {
        for n in 0..self.list.len() {
            let key = self.list[n].key;
            let s = key.surface();
            let mut tiles = Box::new([false; N]);
            let (mut lo, mut hi) = (u32::MAX, 0);
            for t in 0..N {
                if self.owner[t] == Some(n) && want(t) {
                    tiles[t] = true;
                    self.exact[t] &= key.format == DEPTH + 1;
                    self.owner[t] = None;
                    self.held.clear();
                    let row = (t as u32 + TILES - s.base) % TILES / s.pitch;
                    (lo, hi) = (lo.min(row), hi.max(row + 1));
                }
            }
            if lo >= hi {
                continue;
            }
            let at = f.uniform(&transfer(&key, &(lo..hi), 0, &tiles));
            let (layout, pipeline) = &self.stores[&(key.depth(), key.samples())];
            let mut entries = vec![f.edram.as_entire_binding(), f.window()];
            entries.extend(self.list[n].read.iter().map(texture_view));
            entries.push(f.depths.as_entire_binding());
            let bind = group(&f.card.device, layout, &entries);
            let mut pass = f.main().begin_compute_pass(&Default::default());
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &bind, &[at]);
            pass.dispatch_workgroups(key.size().0.div_ceil(8), ((hi - lo) * 16 >> key.msaa.1).div_ceil(8), 1);
        }
    }

    /// Fill tiles of a target from the buffer.
    fn load(&mut self, f: &mut Core, me: usize, rows: &std::ops::Range<u32>, tiles: &Tiles) {
        let Target { key, high, .. } = self.list[me];
        let word = |bit| if bit == 0 { high as u32 } else { bit };
        let ready: Vec<_> = key.bits().iter().map(|&bit| (bit, f.uniform(&transfer(&key, rows, word(bit), tiles)))).collect();
        let bind = group(&f.card.device, &self.layout, &[f.edram.as_entire_binding(), f.window(), f.depths.as_entire_binding()]);
        let view = &self.list[me].view;
        let mut pass = if key.depth() { begin(f.main(), &[], Some(view), None) } else { begin(f.main(), &[Some(view)], None, None) };
        let (w, h) = key.size();
        let top = (rows.start * 16 >> key.msaa.1).min(h);
        pass.set_scissor_rect(0, top, w, (rows.end * 16 >> key.msaa.1).min(h) - top);
        pass.set_stencil_reference(0xFF);
        for (bit, at) in ready {
            pass.set_pipeline(&self.loads[&(key.host(), key.samples(), bit)]);
            if bit == 0 {
                pass.set_stencil_reference(0);
            } else {
                pass.set_stencil_reference(0xFF);
            }
            pass.set_bind_group(0, &bind, &[at]);
            pass.draw(0..3, 0..1);
        }
    }
}

/// A render pass that keeps what its targets hold.
pub fn begin<'a>(
    e: &'a mut CommandEncoder,
    colors: &[Option<&TextureView>],
    depth: Option<&TextureView>,
    occlusion_query_set: Option<&QuerySet>,
) -> RenderPass<'a> {
    fn keep<T>() -> Operations<T> {
        Operations { load: LoadOp::Load, store: StoreOp::Store }
    }
    let colors: Vec<_> = colors
        .iter()
        .map(|c| c.map(|view| RenderPassColorAttachment { view, depth_slice: None, resolve_target: None, ops: keep() }))
        .collect();
    e.begin_render_pass(&RenderPassDescriptor {
        label: None,
        color_attachments: &colors,
        depth_stencil_attachment: depth.map(|view| RenderPassDepthStencilAttachment {
            view,
            depth_ops: Some(keep()),
            stencil_ops: Some(keep()),
        }),
        occlusion_query_set,
        ..Default::default()
    })
}

fn words_entry(binding: u32, visibility: ShaderStages, read_only: bool) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Buffer { ty: BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

pub fn uniform_entry(binding: u32, visibility: ShaderStages) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Buffer { ty: BufferBindingType::Uniform, has_dynamic_offset: true, min_binding_size: None },
        count: None,
    }
}

fn store_layout(d: &Device, depth: bool, multisampled: bool) -> BindGroupLayout {
    let texture = |binding, sample_type| BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::COMPUTE,
        ty: BindingType::Texture { sample_type, view_dimension: TextureViewDimension::D2, multisampled },
        count: None,
    };
    let mut entries = vec![words_entry(0, ShaderStages::COMPUTE, false), uniform_entry(1, ShaderStages::COMPUTE)];
    if depth {
        entries.push(texture(2, TextureSampleType::Depth));
        entries.push(texture(3, TextureSampleType::Uint));
        entries.push(words_entry(4, ShaderStages::COMPUTE, false));
    } else {
        entries.push(texture(2, TextureSampleType::Float { filterable: false }));
        entries.push(words_entry(3, ShaderStages::COMPUTE, false));
    }
    d.create_bind_group_layout(&BindGroupLayoutDescriptor { label: None, entries: &entries })
}

fn load_layout(d: &Device) -> BindGroupLayout {
    d.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: None,
        entries: &[
            words_entry(0, ShaderStages::FRAGMENT, true),
            uniform_entry(1, ShaderStages::FRAGMENT),
            words_entry(2, ShaderStages::FRAGMENT, true),
        ],
    })
}

/// The common part of edram.wgsl and the part called `name`.
fn source(name: &str, access: &str, multi: bool) -> String {
    let mut parts = include_str!("edram.wgsl").split("//#");
    let common = parts.next().unwrap();
    let part = parts.find_map(|p| p.strip_prefix(name)).unwrap();
    let text = [include_str!("formats.wgsl"), common, part].concat();
    let (depth, plain, sample) = if multi {
        ("texture_depth_multisampled_2d", "texture_multisampled_2d", "i32(host_sample(t.surface, n))")
    } else {
        ("texture_depth_2d", "texture_2d", "0")
    };
    text.replace("EDRAM_ACCESS", access).replace("DEPTH_SOURCE", depth).replace("SOURCE", plain).replace("SAMPLE", sample)
}

fn store_name(depth: bool) -> &'static str {
    if depth { "store_depth" } else { "store_color" }
}

fn load_pipeline(d: &Device, layout: &BindGroupLayout, module: &ShaderModule, key: &Key, bit: u32) -> RenderPipeline {
    let face = |pass_op| StencilFaceState {
        compare: CompareFunction::Always,
        fail_op: StencilOperation::Keep,
        depth_fail_op: StencilOperation::Keep,
        pass_op,
    };
    let depth_stencil = key.depth().then(|| DepthStencilState {
        format: key.host(),
        depth_write_enabled: Some(bit == 0),
        depth_compare: Some(CompareFunction::Always),
        stencil: StencilState {
            front: face(StencilOperation::Replace),
            back: face(StencilOperation::Replace),
            read_mask: 0xFF,
            write_mask: if bit == 0 { 0xFF } else { bit },
        },
        bias: Default::default(),
    });
    let layout =
        d.create_pipeline_layout(&PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(layout)], immediate_size: 0 });
    let target = [Some(ColorTargetState { format: key.host(), blend: None, write_mask: ColorWrites::ALL })];
    d.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("load"),
        layout: Some(&layout),
        vertex: VertexState { module, entry_point: Some("cover"), compilation_options: Default::default(), buffers: &[] },
        primitive: Default::default(),
        depth_stencil,
        multisample: MultisampleState { count: key.samples(), ..Default::default() },
        fragment: Some(FragmentState {
            module,
            entry_point: Some(match (key.depth(), bit) {
                (false, _) => "load_color",
                (_, 0) => "load_depth",
                _ => "load_stencil",
            }),
            compilation_options: Default::default(),
            targets: if key.depth() { &[] } else { &target },
        }),
        multiview_mask: None,
        cache: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edram::Edram;
    use crate::host::{Card, Host};

    /// Loading tiles into a target and storing them again must not change a
    /// bit: a draw that covers part of a tile keeps the rest.
    #[test]
    fn tiles_keep_their_bits_in_every_format() {
        let Ok(card) = Card::open() else {
            eprintln!("skipped: no graphics card");
            return;
        };
        let mut host = Host::new(card);
        for format in [0, 1, 2, 3, 4, 5, 6, 7, DEPTH, DEPTH + 1] {
            let mut seed = 0x1234_5678u32;
            let mut words = vec![0u32; N * 1280];
            for (n, w) in words.iter_mut().enumerate() {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                *w = match format {
                    // The lowest signed value reads as the one above it,
                    // and exponent 31 is beyond what the host keeps.
                    4 | 5 => (seed ^ seed >> 13) | 0x0001_0001,
                    6 | 7 => (seed ^ seed >> 13) & 0xBFFF_BFFF,
                    // Every depth value there is comes by at some point.
                    _ if format >= DEPTH => (n as u32).wrapping_mul(0x65_4321) << 8 | seed >> 24,
                    _ => seed ^ seed >> 13,
                };
            }
            let edram = Edram::default();
            edram.fill(&words.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>());
            for msaa in [(0, 0), (0, 1), (1, 1)] {
                host.load_edram(&edram);
                let key = Key::new(7, 640, msaa, format);
                let rows = (32, 160);
                host.touch(key, rows);
                let back = Edram::default();
                host.save_edram(&back);
                let wrong: Vec<_> = back.copy().into_iter().zip(words.iter().copied()).filter(|(a, b)| a != b).collect();
                let some = wrong.iter().take(12).map(|(a, b)| format!("{b:08x} became {a:08x}")).collect::<Vec<_>>();
                assert!(wrong.is_empty(), "format {format} with {msaa:?}: {} words, {some:#?}", wrong.len());
            }
        }
    }
}
