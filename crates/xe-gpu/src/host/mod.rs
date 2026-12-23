//! Rendering on the host's graphics card.
//!
//! The card has its own copy of guest memory ([`Pages`] knows how good it
//! is) and of EDRAM. Shaders fetch vertices from that copy, compute shaders
//! decode textures from it, and resolves write to it. What resolves wrote
//! gets to real memory when something there is about to look
//! ([`Host::settle`]).
//!
//! EDRAM is a buffer of bits, with host render targets as caches of its
//! tiles (`target.rs`). The alternative, blending in the buffer with an
//! ordered pixel shader, is exact but needs an extension wgpu does not have
//! and gives up the card's own blending and depth hardware.

mod device;
mod pages;
mod pipeline;
mod target;
mod texture;

use std::collections::HashMap;
use std::ops::{Deref, DerefMut, Range};
use std::sync::Arc;

use wgpu::*;

pub use device::{Card, descriptor, rank, suits};
pub use pages::Pages;

use crate::draw::{self, Indices, Resolve, Window, bits, reg, sbits};
use crate::edram::{Edram, TILES};
use crate::format::{Endian, target as rt};
use crate::scanout::Front;
use crate::shader::wgsl::Code;
use crate::shader::{Env, Kind, Shader};
use pipeline::{Pipeline, Pixels, Shape};
use target::Targets;
use texture::Textures;

pub const MEMORY: u64 = 512 << 20;
const EDRAM: u64 = TILES as u64 * 80 * 16 * 4;
/// Most uniform data a shader sees at once.
const WINDOW: u64 = 64 << 10;
const UNIFORMS: usize = 8 << 20;
/// Most vertex indices between submissions.
const INDICES: usize = 4 << 20;

/// What recording commands takes. Uniforms and indices collect here and are
/// uploaded when the commands are submitted.
pub(crate) struct Core {
    card: Card,
    mem: Buffer,
    edram: Buffer,
    uniforms: Buffer,
    indices: Buffer,
    uniform_data: Vec<u32>,
    index_data: Vec<u32>,
    /// Commands that go before those of `main`.
    early: Option<CommandEncoder>,
    main: Option<CommandEncoder>,
    /// The pass being recorded into `main`, and what it draws to.
    pass: Option<(Attachments, RenderPass<'static>)>,
    pages: Pages,
    /// Counts submissions.
    batch: u64,
    /// Memory that commands in `main` write.
    resolved: Vec<Range<usize>>,
    /// Memory that the operation being recorded uses, as start and length.
    needed: Vec<(usize, usize)>,
    /// There once a game has asked how many samples passed.
    counter: Option<Counter>,
    /// What to count from when there is no counter yet.
    count_from: u32,
}

/// Counts the samples that pass, one query for each render pass.
struct Counter {
    queries: QuerySet,
    used: u32,
    counts: Buffer,
    total: Buffer,
    tally: (BindGroupLayout, ComputePipeline),
}
const QUERIES: u32 = 1024;

type Attachments = ([Option<usize>; 4], Option<usize>);

/// The core together with the memory it copies from.
pub(crate) struct Frame<'a> {
    core: &'a mut Core,
    ram: &'a [u8],
}

impl Deref for Frame<'_> {
    type Target = Core;
    fn deref(&self) -> &Core {
        self.core
    }
}

impl DerefMut for Frame<'_> {
    fn deref_mut(&mut self) -> &mut Core {
        self.core
    }
}

impl<'a> Frame<'a> {
    /// Begin an operation.
    fn new(core: &'a mut Core, ram: &'a [u8]) -> Self {
        core.needed.clear();
        Frame { core, ram }
    }

    /// Bring the card's copy of a range up to date, for the commands that
    /// come next.
    fn upload(&mut self, at: usize, len: usize) {
        if self.pages.any_stale(at, len) {
            // Uploads happen before everything not yet submitted, which may
            // still need what is there now.
            if self.pages.replaces(at, len, self.batch) {
                self.submit();
            }
            let core = &mut *self.core;
            core.pages.stale(at, len, |r| core.card.queue.write_buffer(&core.mem, r.start as u64, &self.ram[r]));
        }
        let batch = self.batch;
        self.pages.using(at, len, batch);
        self.needed.push((at, len));
    }
}

impl Core {
    fn new(card: Card) -> Core {
        let buffer = |label, size, usage| card.device.create_buffer(&BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false });
        let copy = BufferUsages::COPY_DST | BufferUsages::COPY_SRC;
        Core {
            mem: buffer("memory", MEMORY, BufferUsages::STORAGE | copy),
            edram: buffer("edram", EDRAM, BufferUsages::STORAGE | copy),
            uniforms: buffer("uniforms", UNIFORMS as u64 + WINDOW, BufferUsages::UNIFORM | BufferUsages::COPY_DST),
            indices: buffer("indices", INDICES as u64 * 4, BufferUsages::INDEX | BufferUsages::STORAGE | BufferUsages::COPY_DST),
            uniform_data: Vec::new(),
            index_data: Vec::new(),
            early: None,
            main: None,
            pass: None,
            pages: Pages::new(MEMORY as usize),
            batch: 1,
            resolved: Vec::new(),
            needed: Vec::new(),
            counter: None,
            count_from: 0,
            card,
        }
    }

    fn end_pass(&mut self) {
        if let Some((_, mut pass)) = self.pass.take()
            && self.counter.is_some()
        {
            pass.end_occlusion_query();
        }
    }

    /// Add up what has been counted, and report it at a place in memory.
    fn tally(&mut self, at: Option<usize>) {
        self.end_pass();
        self.room(0);
        let Some(used) = self.counter.as_mut().map(|c| std::mem::take(&mut c.used)) else { return };
        let offset = self.uniform(&[used, at.map_or(!0, |at| at as u32 / 4)]);
        self.main();
        let c = self.counter.as_ref().unwrap();
        let (layout, pipeline) = &c.tally;
        let resources = [c.counts.as_entire_binding(), self.window(), c.total.as_entire_binding(), self.mem.as_entire_binding()];
        let bind = group(&self.card.device, layout, &resources);
        let e = self.main.as_mut().unwrap();
        if used > 0 {
            e.resolve_query_set(&c.queries, 0..used, &c.counts, 0);
        }
        let mut pass = e.begin_compute_pass(&Default::default());
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind, &[offset]);
        pass.dispatch_workgroups(1, 1, 1);
    }

    fn main(&mut self) -> &mut CommandEncoder {
        self.end_pass();
        self.main.get_or_insert_with(|| self.card.device.create_command_encoder(&Default::default()))
    }

    fn early(&mut self) -> &mut CommandEncoder {
        self.early.get_or_insert_with(|| self.card.device.create_command_encoder(&Default::default()))
    }

    /// Submit now unless there is room for one more operation with this
    /// many indices. Uniforms are only good until the next submission, so
    /// this must come before an operation makes any.
    fn room(&mut self, indices: usize) {
        if self.uniform_data.len() * 4 > UNIFORMS - (1 << 20) || self.index_data.len() + indices > INDICES {
            self.submit();
        }
    }

    /// Where the words are, as an offset of [`Core::window`].
    fn uniform(&mut self, words: &[u32]) -> u32 {
        let at = self.uniform_data.len().next_multiple_of(64);
        self.uniform_data.resize(at, 0);
        self.uniform_data.extend_from_slice(words);
        assert!(self.uniform_data.len() * 4 <= UNIFORMS);
        at as u32 * 4
    }

    fn window(&self) -> BindingResource<'_> {
        BindingResource::Buffer(BufferBinding { buffer: &self.uniforms, offset: 0, size: BufferSize::new(WINDOW) })
    }

    fn submit(&mut self) {
        self.end_pass();
        let (early, main) = (self.early.take(), self.main.take());
        if early.is_none() && main.is_none() {
            return;
        }
        for (buffer, data) in [(&self.uniforms, &mut self.uniform_data), (&self.indices, &mut self.index_data)] {
            if !data.is_empty() {
                self.card.queue.write_buffer(buffer, 0, bytes(data));
                data.clear();
            }
        }
        self.card.queue.submit([early, main].into_iter().flatten().map(CommandEncoder::finish));
        self.batch += 1;
        self.resolved.clear();
        // The operation being recorded goes into the next batch.
        for &(at, len) in &self.needed {
            self.pages.using(at, len, self.batch);
        }
    }

    /// Submit, and read ranges of a buffer once everything is done.
    fn read(&mut self, buffer: &Buffer, ranges: &[Range<usize>], mut out: impl FnMut(&Range<usize>, &[u8])) {
        let size: usize = ranges.iter().map(|r| r.len()).sum();
        let staging = self.card.device.create_buffer(&BufferDescriptor {
            label: Some("readback"),
            size: size as u64,
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let e = self.main();
        let mut at = 0;
        for r in ranges {
            e.copy_buffer_to_buffer(buffer, r.start as u64, &staging, at, Some(r.len() as u64));
            at += r.len() as u64;
        }
        self.submit();
        staging.map_async(MapMode::Read, .., |r| r.expect("reading back from the graphics card"));
        self.card.wait();
        let data = staging.get_mapped_range(..).expect("reading back from the graphics card");
        let mut at = 0;
        for r in ranges {
            out(r, &data[at..at + r.len()]);
            at += r.len();
        }
    }
}

struct Program {
    id: u32,
    shader: Arc<Shader>,
    /// By which of its textures are volumes.
    code: HashMap<u32, Arc<Code>>,
}

impl Program {
    fn code(&mut self, volumes: u32) -> Arc<Code> {
        let shader = &self.shader;
        self.code.entry(volumes).or_insert_with(|| Arc::new(shader.wgsl(volumes))).clone()
    }
}

struct Computes {
    resolve: (BindGroupLayout, ComputePipeline),
    fill: (BindGroupLayout, ComputePipeline),
}

pub struct Host {
    core: Core,
    targets: Targets,
    textures: Textures,
    programs: HashMap<(bool, Vec<u32>), Program>,
    pipelines: HashMap<pipeline::Key, Arc<Pipeline>>,
    common: BindGroupLayout,
    bind: BindGroup,
    /// Textures and samplers, by pipeline and their numbers.
    groups: HashMap<(pipeline::Key, Vec<u64>), BindGroup>,
    /// Stands in for textures that are not there: flat and volume.
    blank: [TextureView; 2],
    computes: Computes,
    scanout: Option<(BindGroupLayout, ComputePipeline)>,
    /// Things games asked for that are not implemented, each once.
    pub notes: Vec<String>,
}

/// Why the host cannot do a draw.
pub struct Unable;

impl Host {
    pub fn new(card: Card) -> Host {
        let core = Core::new(card);
        let d = &core.card.device;
        let common = pipeline::common_layout(d);
        let bind = group(d, &common, &[core.mem.as_entire_binding(), core.window(), core.indices.as_entire_binding()]);
        let blank = [TextureDimension::D2, TextureDimension::D3].map(|dimension| {
            let t = d.create_texture(&TextureDescriptor {
                label: Some("blank"),
                size: Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension,
                format: TextureFormat::Rgba8Unorm,
                usage: TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            t.create_view(&TextureViewDescriptor {
                dimension: Some(if dimension == TextureDimension::D3 { TextureViewDimension::D3 } else { TextureViewDimension::D2Array }),
                ..Default::default()
            })
        });
        let compute_layout = |entries: &[BindGroupLayoutEntry]| d.create_bind_group_layout(&BindGroupLayoutDescriptor { label: None, entries });
        let (c, uniform) = (ShaderStages::COMPUTE, target::uniform_entry(1, ShaderStages::COMPUTE));
        let resolve = compute_layout(&[storage_entry(0, c, true), uniform, storage_entry(2, c, false)]);
        let fill = compute_layout(&[storage_entry(0, c, false), uniform]);
        let formats = include_str!("formats.wgsl");
        let computes = Computes {
            resolve: {
                let p = compute(d, &resolve, &[formats, include_str!("resolve.wgsl")].concat(), "resolve");
                (resolve, p)
            },
            fill: {
                let p = compute(d, &fill, &[formats, include_str!("fill.wgsl")].concat(), "fill");
                (fill, p)
            },
        };
        Host {
            targets: Targets::default(),
            textures: Textures::default(),
            programs: HashMap::new(),
            pipelines: HashMap::new(),
            groups: HashMap::new(),
            scanout: None,
            notes: Vec::new(),
            common,
            bind,
            blank,
            computes,
            core,
        }
    }

    pub fn name(&self) -> &str {
        &self.core.card.name
    }

    pub fn card(&self) -> &Card {
        &self.core.card
    }

    pub fn pages(&self) -> &Pages {
        &self.core.pages
    }

    pub fn pages_mut(&mut self) -> &mut Pages {
        &mut self.core.pages
    }

    fn note(&mut self, s: String) {
        if !self.notes.contains(&s) && self.notes.len() < 200 {
            self.notes.push(s);
        }
    }

    /// Start working on what has been recorded.
    pub fn submit(&mut self) {
        self.core.submit();
    }

    /// Wait until the card has done everything submitted.
    pub fn wait(&self) {
        self.core.card.wait();
    }

    /// Get everything resolves wrote to `ram`.
    pub fn settle(&mut self, ram: &mut [u8]) {
        let ranges = self.core.pages.all_pending();
        if ranges.is_empty() {
            return;
        }
        let mem = self.core.mem.clone();
        self.core.read(&mem, &ranges, |r, b| ram[r.clone()].copy_from_slice(b));
        self.core.pages.settled(&ranges);
    }

    /// Get the content of EDRAM.
    pub fn save_edram(&mut self, edram: &Edram) {
        let mut f = Frame::new(&mut self.core, &[]);
        f.room(0);
        self.targets.flush_all(&mut f);
        let buffer = self.core.edram.clone();
        let whole = 0..EDRAM as usize;
        self.core.read(&buffer, std::slice::from_ref(&whole), |_, b| edram.fill(b));
    }

    /// Samples that have passed the depth and stencil tests.
    pub fn passed(&mut self) -> u32 {
        self.core.tally(None);
        let mut n = self.core.count_from;
        if let Some(total) = self.core.counter.as_ref().map(|c| c.total.clone()) {
            self.core.read(&total, &[0..4], |_, b| n = u32::from_le_bytes(b.try_into().unwrap()));
        }
        n
    }

    pub fn count_from(&mut self, passed: u32) {
        self.core.submit();
        self.core.count_from = passed;
        if let Some(c) = &mut self.core.counter {
            c.used = 0;
            self.core.card.queue.write_buffer(&c.total, 0, &passed.to_le_bytes());
        }
    }

    /// Draws only count once this has been called.
    pub fn start_counting(&mut self) {
        let core = &mut self.core;
        if core.counter.is_none() {
            core.end_pass();
            let d = &core.card.device;
            let c = ShaderStages::COMPUTE;
            let layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: None,
                entries: &[storage_entry(0, c, true), target::uniform_entry(1, c), storage_entry(2, c, false), storage_entry(3, c, false)],
            });
            let pipeline = compute(d, &layout, include_str!("tally.wgsl"), "tally");
            let buffer = |label, size, usage| d.create_buffer(&BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false });
            let total = buffer("total", 4, BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST);
            core.card.queue.write_buffer(&total, 0, &core.count_from.to_le_bytes());
            core.counter = Some(Counter {
                queries: d.create_query_set(&QuerySetDescriptor { label: None, ty: QueryType::Occlusion, count: QUERIES }),
                used: 0,
                counts: buffer("counts", QUERIES as u64 * 8, BufferUsages::QUERY_RESOLVE | BufferUsages::STORAGE),
                total,
                tally: (layout, pipeline),
            });
        }
    }

    /// See [`crate::Graphics::report_passed`].
    pub fn report_passed(&mut self, at: usize, ram: &[u8]) {
        let page = at & !(pages::PAGE - 1);
        let mut f = Frame::new(&mut self.core, ram);
        f.upload(page, pages::PAGE);
        f.tally(Some(at & !3));
        f.pages.resolved(page, pages::PAGE);
        f.resolved.push(page..page + pages::PAGE);
    }

    /// Replace the content of EDRAM.
    pub fn load_edram(&mut self, edram: &Edram) {
        self.core.submit();
        self.targets.forget();
        self.core.card.queue.write_buffer(&self.core.edram, 0, bytes(&edram.copy()));
    }

    /// Have a target hold some rows, as if something small was drawn there.
    #[cfg(test)]
    fn touch(&mut self, key: target::Key, y: (u32, u32)) {
        self.targets.acquire(&mut Frame::new(&mut self.core, &[]), key, y);
    }

    /// Memory is no longer what it was, all of it.
    pub fn forget_memory(&mut self) {
        self.core.submit();
        self.core.pages.reset();
    }

    fn program(&mut self, kind: Kind, words: &[u32]) -> (bool, Vec<u32>) {
        let key = (kind == Kind::Vertex, words.to_vec());
        if !self.programs.contains_key(&key) {
            let shader = Arc::new(Shader::new(kind, words));
            for u in &shader.unsupported {
                self.note(format!("shader: {u}"));
            }
            let id = self.programs.len() as u32;
            self.programs.insert(key.clone(), Program { id, shader, code: HashMap::new() });
        }
        key
    }

    /// Carry out one draw. Memory must have no stale data the card wrote in
    /// what the draw's indices came from.
    pub fn draw(&mut self, regs: &[u32], code: &[Vec<u32>; 2], prim: u32, indices: &Indices, ram: &mut [u8]) -> Result<(), Unable> {
        let mode = regs[reg::MODECONTROL] & 7;
        let writes = mode == 4 && regs[reg::COLOR_MASK] & 0xFFFF != 0 || regs[reg::DEPTHCONTROL] & 3 != 0;
        if !(4..=6).contains(&mode) || mode != 6 && !writes {
            return Ok(());
        }
        let vkey = self.program(Kind::Vertex, &code[0]);
        if mode == 6 {
            let vs = self.programs[&vkey].shader.clone();
            return self.resolve(regs, &vs, ram);
        }
        let pkey = self.program(Kind::Pixel, &code[1]);
        let auto: Vec<u32>;
        let list = match indices {
            Indices::Auto(n) => {
                auto = (0..*n).collect();
                &auto
            }
            Indices::List(l) => l,
        };
        let reset = (regs[reg::SC_MODE_CNTL] >> 21 & 1 != 0).then_some(regs[reg::RESET_INDX]);
        let Some(prims) = draw::assemble(prim, list, reset) else {
            self.note(format!("primitive type {prim}"));
            return Ok(());
        };
        if prims.is_empty() {
            return Ok(());
        }
        let Some(d) = Drawing::new(regs, prim, self.programs[&pkey].shader.exports)? else { return Ok(()) };

        let ps = &self.programs[&pkey].shader;
        let (ps_exports, vs_exports) = (ps.exports, self.programs[&vkey].shader.exports);
        let colors = mode == 4;
        let mut used = [0u32; 2];
        let mut volumes = [0u32; 2];
        for (n, key) in [(0, &vkey), (1, &pkey)] {
            if n == 1 && !colors {
                continue;
            }
            for t in self.programs[key].shader.textures() {
                let at = reg::FETCH + 6 * t as usize;
                used[n] |= 1 << t;
                volumes[n] |= ((bits(regs[at + 5], 9, 2) == 2) as u32) << t;
            }
        }
        let vs = self.programs.get_mut(&vkey).unwrap().code(volumes[0]);
        let ps_code = if colors { self.programs.get_mut(&pkey).unwrap().code(volumes[1]) } else { Default::default() };

        // Uploads first: they may submit, and what follows counts on its
        // uniforms staying put.
        let mut f = Frame::new(&mut self.core, ram);
        for &c in &vs.vertex_fetches {
            let (at, len) = texture::vertex_range(regs, c);
            f.upload(at, len);
        }
        for t in (0..32).filter(|t| (used[0] | used[1]) >> t & 1 != 0) {
            self.textures.upload(&mut f, constant(regs, t));
        }
        if f.counter.as_ref().is_some_and(|c| c.used == QUERIES) {
            f.tally(None);
        }
        f.room(prims.len() * 3);

        let (mut views, mut samplers, mut ids) = (Vec::new(), Vec::new(), Vec::new());
        let mut infos = Vec::new();
        for (n, code) in [(0, &vs), (1, &ps_code)] {
            let mut found = Vec::new();
            for &slot in &code.textures {
                let t = self.textures.get(&mut f, constant(regs, slot as u32));
                ids.push(t.as_ref().map_or(0, |t| t.0.id));
                infos.push(t.as_ref().map_or([0; 12], |t| texture::words(&t.1)));
                views.push(t.as_ref().map_or_else(|| self.blank[(volumes[n] >> slot & 1) as usize].clone(), |t| t.0.view.clone()));
                found.push((slot, t.map(|t| t.1)));
            }
            for s in &code.samplers {
                let guest = found.iter().find(|f| f.0 == s.slot).and_then(|f| f.1.as_ref());
                let (sampler, id) = self.textures.sampler(&f, guest, *s);
                ids.push(id);
                samplers.push((n, sampler));
            }
        }

        // The surfaces.
        let mut attachments: Attachments = ([None; 4], None);
        let rows = d.rows();
        let open = f.pass.as_ref().map(|p| p.0);
        for (n, t) in d.colors.iter().enumerate() {
            if let Some(key) = t {
                attachments.0[n] = Some(self.targets.acquire(&mut f, *key, rows));
            }
        }
        if let Some(key) = &d.depth {
            attachments.1 = Some(self.targets.acquire(&mut f, *key, rows));
        }

        let key = pipeline::Key {
            vertex: self.programs[&vkey].id,
            pixels: colors.then(|| Pixels {
                id: self.programs[&pkey].id,
                interps: (bits(regs[reg::PROGRAM_CNTL], 20, 4) + 1).min(16),
                flat: !regs[reg::INTERPOLATOR_CNTL] & 0xFFFF,
                param_gen: (regs[reg::PROGRAM_CNTL] >> 18 & 1 != 0).then_some((bits(regs[reg::CONTEXT_MISC], 8, 8) & 63) as u8),
                alpha_test: d.alpha.is_some(),
                alpha_to_mask: regs[reg::COLORCONTROL] & 16 != 0,
                half_depth: d.depth.is_some_and(|k| k.format != target::DEPTH),
            }),
            volumes,
            shape: d.shape,
            ..d.key
        };
        let pipe = match self.pipelines.get(&key) {
            Some(p) => p.clone(),
            None => {
                let p = Arc::new(pipeline::build(&f.card.device, &self.common, &key, (vs.clone(), vs_exports), (ps_code.clone(), ps_exports)));
                self.pipelines.insert(key, p.clone());
                p
            }
        };
        if std::mem::take(&mut self.textures.dropped) || self.groups.len() > 4096 {
            self.groups.clear();
        }
        let binds = self
            .groups
            .entry((key, ids))
            .or_insert_with(|| {
                let mut entries = Vec::new();
                let mut views = views.iter();
                for (n, code) in [(0, &vs), (1, &ps_code)] {
                    entries.extend(views.by_ref().take(code.textures.len()).map(texture_view));
                    entries.extend(samplers.iter().filter(|s| s.0 == n).map(|s| BindingResource::Sampler(&s.1)));
                }
                group(&f.card.device, &pipe.textures, &entries)
            })
            .clone();

        let first = f.index_data.len() as u32;
        f.index_data.extend(prims.iter().flatten());
        let at = f.uniform(&d.uniforms(regs, first, &pipe, &infos));

        if open != Some(attachments) || f.pass.is_none() {
            let colors = attachments.0.map(|t| t.map(|t| self.targets.view(t)));
            let count = colors.iter().rposition(|t| t.is_some()).map_or(0, |n| n + 1);
            f.main();
            let core = &mut *f.core;
            let queries = core.counter.as_ref().map(|c| &c.queries);
            let depth = attachments.1.map(|t| self.targets.view(t));
            let mut pass = target::begin(core.main.as_mut().unwrap(), &colors[..count], depth, queries).forget_lifetime();
            if let Some(c) = &mut core.counter {
                pass.begin_occlusion_query(c.used);
                c.used += 1;
            }
            f.pass = Some((attachments, pass));
        }
        let core = &mut *f.core;
        let pass = &mut core.pass.as_mut().unwrap().1;
        pass.set_pipeline(&pipe.pipeline);
        pass.set_bind_group(0, &self.bind, &[at]);
        pass.set_bind_group(1, &binds, &[]);
        let c = d.clip;
        pass.set_scissor_rect(c[0], c[1], c[2] - c[0], c[3] - c[1]);
        pass.set_blend_constant(d.constant);
        pass.set_stencil_reference(regs[reg::STENCIL] & 0xFF);
        let n = prims.len() as u32;
        if d.shape == Shape::Polygon {
            pass.set_index_buffer(core.indices.slice(..), IndexFormat::Uint32);
            pass.draw_indexed(first..first + 3 * n, 0, 0..1);
        } else {
            pass.draw(0..6 * n, 0..1);
        }
        Ok(())
    }

    /// Copy a rectangle of EDRAM to memory and/or clear it.
    fn resolve(&mut self, regs: &[u32], vs: &Shader, ram: &mut [u8]) -> Result<(), Unable> {
        // Its corners are few and needed here.
        if vs.textures().next().is_some() {
            return Err(Unable);
        }
        let fetched = vs.wgsl(0).vertex_fetches;
        if fetched.iter().any(|&c| {
            let (at, len) = texture::vertex_range(regs, c);
            self.core.pages.pending(at, len)
        }) {
            self.settle(ram);
        }
        let verts = draw::shade_vertices(vs, &Env { regs, ram, textures: &[] }, &[0, 1, 2], None);
        let Some(r) = Resolve::new(regs, &Window::new(regs), &verts) else { return Ok(()) };
        if r.command == 2 {
            self.note("resolve with constant one".into());
        }
        let [x0, y0, x1, y1] = r.area.map(|v| v as u32);
        let width = draw::pitch(regs);
        let depth = target::Key::new(r.depth.base, width, r.msaa, target::DEPTH + r.float as u32);
        let color = r.color.map(|(s, f)| target::Key::new(s.base, width, r.msaa, f));
        let mut f = Frame::new(&mut self.core, ram);
        // One that stores nothing needs nothing read either: only the
        // software renderer keeps the hash.
        if r.command < 2 {
            let key = color.unwrap_or(depth);
            let d = &r.dest;
            let format = r.format as u32;
            let log2 = match format {
                2 | 8 | 9 => 0,
                3 | 4 | 5 | 10 | 15 | 24 | 27 | 30 if color.is_some() => 1,
                26 | 29 | 32 | 37 if color.is_some() => 3,
                38 if color.is_some() => 4,
                _ => 2,
            };
            if color.is_some() && crate::format::encode(r.format, [0.0; 4]).is_none() {
                self.note(format!("resolve to texture format {format}"));
                return Ok(());
            }
            let row = d.pitch.next_multiple_of(32) as usize;
            let (from, len) = if d.volume {
                (0, row * d.height.next_multiple_of(32) as usize * 4 * (d.slice as usize / 4 + 1))
            } else {
                let top = (y0 & !31) as usize * row;
                (top, y1.next_multiple_of(32) as usize * row - top)
            };
            let at = (d.base & 0x1FFF_FFFF) as usize;
            let (at, end) = (at + (from << log2) & !(pages::PAGE - 1), (at + (from + len << log2)).next_multiple_of(pages::PAGE));
            f.upload(at, end - at);
            f.room(0);
            self.targets.flush(&mut f, key, (y0, y1));
            let mut w = target::surface_words(&key).to_vec();
            if color.is_none() {
                w[4] = 0;
            }
            w.extend([x0, y0, x1, y1]);
            w.extend([d.base, d.pitch, d.height, d.volume as u32, d.slice, endian(d.endian), format, r.swap as u32]);
            w.extend([r.picks.start, r.picks.len() as u32, r.scale.to_bits(), r.float as u32]);
            let offset = f.uniform(&w);
            let bind = group(&f.card.device, &self.computes.resolve.0, &[f.edram.as_entire_binding(), f.window(), f.mem.as_entire_binding()]);
            let mut pass = f.main().begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.computes.resolve.1);
            pass.set_bind_group(0, &bind, &[offset]);
            pass.dispatch_workgroups((x1 - (x0 & !7)).div_ceil(8), (y1 - (y0 & !7)).div_ceil(8), 1);
            drop(pass);
            f.pages.resolved(at, end - at);
            f.resolved.push(at..end);
        }
        let mut fill = |key: target::Key, value: [u32; 2]| {
            f.room(0);
            self.targets.replace(&mut f, key, (y0, y1));
            let mut w = target::surface_words(&key).to_vec();
            let (sx, sy) = key.msaa;
            w.extend([x0 << sx, y0 << sy, x1 << sx, y1 << sy, value[0], value[1], 0, 0]);
            let offset = f.uniform(&w);
            let bind = group(&f.card.device, &self.computes.fill.0, &[f.edram.as_entire_binding(), f.window()]);
            let mut pass = f.main().begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.computes.fill.1);
            pass.set_bind_group(0, &bind, &[offset]);
            pass.dispatch_workgroups((x1 - x0 << sx).div_ceil(8), (y1 - y0 << sy).div_ceil(8), 1);
        };
        if let (true, Some(key)) = (r.clear_color, color) {
            let hi = regs[reg::COLOR_CLEAR];
            fill(key, if key.surface().words == 2 { [regs[reg::COLOR_CLEAR_LO], hi] } else { [hi, 0] });
        }
        if r.clear_depth {
            fill(depth, [regs[reg::DEPTH_CLEAR], 0]);
        }
        Ok(())
    }

    /// Draw the front buffer into a texture, `Rgba8Unorm` and at least its
    /// size.
    pub fn show(&mut self, front: &Front, ram: &[u8], picture: &TextureView) {
        let mut f = Frame::new(&mut self.core, ram);
        let size = front.pitch.next_multiple_of(32) as usize * front.height.next_multiple_of(32) as usize * 4;
        f.upload((front.base & 0x1FFF_FFFF) as usize, size);
        f.room(0);
        let (layout, pipeline) = self.scanout.get_or_insert_with(|| {
            let d = &f.card.device;
            let c = ShaderStages::COMPUTE;
            let layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: None,
                entries: &[
                    storage_entry(0, c, true),
                    target::uniform_entry(1, c),
                    BindGroupLayoutEntry {
                        binding: 2,
                        visibility: c,
                        ty: BindingType::StorageTexture {
                            access: StorageTextureAccess::WriteOnly,
                            format: TextureFormat::Rgba8Unorm,
                            view_dimension: TextureViewDimension::D2,
                        },
                        count: None,
                    },
                ],
            });
            let p = compute(d, &layout, &[include_str!("formats.wgsl"), include_str!("scanout.wgsl")].concat(), "scanout");
            (layout, p)
        });
        let offset = f.uniform(&[front.base, front.pitch, front.width, front.height, front.deep as u32]);
        let bind = group(&f.card.device, layout, &[f.mem.as_entire_binding(), f.window(), texture_view(picture)]);
        let mut pass = f.main().begin_compute_pass(&Default::default());
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind, &[offset]);
        pass.dispatch_workgroups(front.width.div_ceil(8), front.height.div_ceil(8), 1);
        drop(pass);
        self.core.submit();
    }
}

/// The state of a draw, decoded from the registers.
struct Drawing {
    window: Window,
    shape: Shape,
    /// Left, top, right, bottom in pixels.
    clip: [u32; 4],
    /// Host target size.
    size: (u32, u32),
    colors: [Option<target::Key>; 4],
    depth: Option<target::Key>,
    alpha: Option<u32>,
    constant: Color,
    /// The parts of the pipeline key that do not depend on shaders.
    key: pipeline::Key,
}

impl Drawing {
    /// None when it cannot change anything.
    fn new(regs: &[u32], prim: u32, exports: u64) -> Result<Option<Drawing>, Unable> {
        let mode = regs[reg::SC_MODE_CNTL];
        let shape = match prim {
            1 => Shape::Point,
            2 | 3 | 12 => Shape::Line,
            8 => Shape::Rectangle,
            _ => Shape::Polygon,
        };
        let polygon = shape == Shape::Polygon;
        if polygon && mode & 3 == 3 {
            return Ok(None);
        }
        let (width, msaa) = (draw::pitch(regs), draw::msaa(regs));
        let samples = 1 << (msaa.0 + msaa.1);
        let window = Window::new(regs);
        let pixels = regs[reg::MODECONTROL] & 7 == 4;

        let mut colors = [None; 4];
        let mut targets = [None; 4];
        let mut blends = Constants::default();
        for n in 0..4 {
            let mask = regs[reg::COLOR_MASK] >> (4 * n) & 15;
            let info = regs[reg::COLOR_INFO[n]];
            let format = bits(info, 16, 4);
            let has = (0..4).filter(|&c| rt::component_masks(format)[c] != 0).fold(0, |m, c| m | 1 << c);
            if !pixels || mask & has == 0 || exports >> n & 1 == 0 {
                continue;
            }
            let key = target::Key::new(info & 0xFFF, width, msaa, format);
            colors[n] = Some(key);
            let blend = blend(regs[reg::BLENDCONTROL[n]], &mut blends);
            targets[n] = Some((key.host(), blend, ColorWrites::from_bits_truncate(mask)));
        }
        if blends.color && blends.alpha {
            return Err(Unable);
        }
        let k: [f64; 4] = std::array::from_fn(|c| f32::from_bits(regs[reg::BLEND_RED + c]).clamp(0.0, 1.0) as f64);
        let k = if blends.alpha { [k[3]; 4] } else { k };

        let control = regs[reg::DEPTHCONTROL];
        let depth = (control & 3 != 0).then(|| {
            let info = regs[reg::DEPTH_INFO];
            target::Key::new(info & 0xFFF, width, msaa, target::DEPTH + (info >> 16 & 1))
        });
        let mut depth_state = None;
        if let Some(key) = depth {
            let (front, back) = (regs[reg::STENCIL], regs[reg::STENCIL_BACK]);
            let (stencil, both) = (control & 1 != 0, control & 0x80 != 0);
            if stencil && both && polygon && (front ^ back) & 0xFF_FFFF != 0 {
                return Err(Unable);
            }
            let face = |at: u32| {
                let op = |n: u32| match bits(control, at + n, 3) {
                    1 => StencilOperation::Zero,
                    2 => StencilOperation::Replace,
                    3 => StencilOperation::IncrementClamp,
                    4 => StencilOperation::DecrementClamp,
                    5 => StencilOperation::Invert,
                    6 => StencilOperation::IncrementWrap,
                    7 => StencilOperation::DecrementWrap,
                    _ => StencilOperation::Keep,
                };
                StencilFaceState { compare: compare(bits(control, at, 3)), fail_op: op(3), pass_op: op(6), depth_fail_op: op(9) }
            };
            let front_face = if stencil { face(8) } else { StencilFaceState::IGNORE };
            depth_state = Some(pipeline::Depth {
                format: key.host(),
                write: control & 6 == 6,
                compare: if control & 2 != 0 { compare(bits(control, 4, 3)) } else { CompareFunction::Always },
                front: front_face,
                back: if stencil && both && polygon { face(20) } else { front_face },
                read_mask: front >> 8 & 0xFF,
                write_mask: if stencil { front >> 16 & 0xFF } else { 0 },
            });
        }
        let Some(any) = colors.iter().flatten().next().or(depth.as_ref()) else { return Ok(None) };
        let size = any.size();

        let mut clip = draw::scissor(regs);
        let limit = |v: &mut i32, max: u32| *v = (*v).clamp(0, max as i32);
        limit(&mut clip[2], size.0);
        limit(&mut clip[3], size.1);
        let clips = window.clip && window.w_plain && !window.xy_divided;
        if clips && polygon {
            // Games may leave the scissor open and count on the viewport.
            // Rows below it would pointlessly claim EDRAM tiles.
            let bottom = window.offset[1] + window.scale[1].abs() + window.shift.1 as f32;
            if bottom.is_finite() && bottom >= 1.0 {
                limit(&mut clip[3], bottom.ceil() as u32);
            }
        }
        // The same goes for tiles of another surface of this draw.
        let bases: Vec<u32> = colors.iter().flatten().chain(&depth).map(|k| k.base).collect();
        for k in colors.iter().flatten().chain(&depth) {
            let s = k.surface();
            for room in bases.iter().filter(|&&b| b > s.base).map(|b| b - s.base) {
                if room >= s.pitch {
                    limit(&mut clip[3], (room / s.pitch * 16) >> msaa.1);
                }
            }
        }
        if clip[0] >= clip[2] || clip[1] >= clip[3] {
            return Ok(None);
        }

        let cc = regs[reg::COLORCONTROL];
        let key = pipeline::Key {
            vertex: 0,
            pixels: None,
            volumes: [0; 2],
            shape,
            cull: match mode & 3 {
                1 if polygon => Some(Face::Front),
                2 if polygon => Some(Face::Back),
                _ => None,
            },
            cw_front: mode & 4 != 0,
            samples,
            targets,
            depth: depth_state,
        };
        Ok(Some(Drawing {
            window,
            shape,
            clip: clip.map(|v| v as u32),
            size,
            colors,
            depth,
            alpha: (pixels && cc & 8 != 0 && cc & 7 != 7).then_some(cc & 7),
            constant: Color { r: k[0], g: k[1], b: k[2], a: k[3] },
            key,
        }))
    }

    fn rows(&self) -> (u32, u32) {
        (self.clip[1], self.clip[3])
    }

    /// The words of `Uniforms`.
    fn uniforms(&self, regs: &[u32], first: u32, pipe: &Pipeline, textures: &[[u32; 12]]) -> Vec<u32> {
        let w = &self.window;
        let f = |v: f32| v.to_bits();
        let mut out = Vec::with_capacity(256);
        let half_depth = self.depth.is_some_and(|k| k.format != target::DEPTH);
        out.extend(w.scale.map(f));
        out.push(f(if half_depth { 0.5 } else { 1.0 }));
        // The host has pixel centres on halves.
        let shift = [w.shift.0, w.shift.1].map(|s| s as f32 - w.half + 0.5);
        out.extend([f(w.offset[0] + shift[0]), f(w.offset[1] + shift[1]), f(w.offset[2]), 0]);
        let point = regs[reg::POINT_SIZE];
        let half = match self.shape {
            Shape::Line => [(regs[reg::LINE_CNTL] & 0xFFFF).max(8), 0],
            _ => [point >> 16, point & 0xFFFF],
        };
        out.extend([f(2.0 / self.size.0 as f32), f(2.0 / self.size.1 as f32), f(half[0] as f32 / 16.0), f(half[1] as f32 / 16.0)]);
        out.extend(reg::COLOR_INFO.map(|r| f((sbits(regs[r], 20, 6) as f32).exp2())));
        let clip = w.clip && w.w_plain && !w.xy_divided;
        let gl = regs[reg::CLIP_CNTL] >> 19 & 1 == 0;
        let mode = [clip, w.xy_divided, w.z_divided, w.w_plain, gl];
        let mode = mode.iter().enumerate().fold(0, |m, (n, &on)| m | (on as u32) << n) | bits(regs[reg::CLIP_CNTL], 0, 6) << 8;
        out.extend([mode, first, regs[reg::INDX_OFFSET], self.alpha.unwrap_or(7)]);
        out.extend([regs[reg::ALPHA_REF], 0, 0, 0]);
        out.extend(&regs[reg::USER_CLIP..reg::USER_CLIP + 24]);
        out.extend(&regs[0x4900..0x4908]);
        out.extend(&regs[0x4908..0x4928]);
        for &c in &pipe.vertex.vertex_fetches {
            let k = reg::FETCH + 2 * c as usize;
            out.extend([bits(regs[k], 2, 27), regs[k + 1] & 3, 0, 0]);
        }
        let (v, p) = textures.split_at(pipe.vertex.textures.len());
        let blank = |n: usize, words: usize| if n == 0 { words } else { 0 };
        out.resize(out.len() + blank(pipe.vertex.vertex_fetches.len(), 4), 0);
        for t in [v, p] {
            out.extend(t.iter().flatten());
            out.resize(out.len() + blank(t.len(), 12), 0);
        }
        for (code, base) in [(&pipe.vertex, regs[0x2307]), (&pipe.pixel, regs[0x2308])] {
            for &n in &code.constants {
                let at = 0x4000 + 4 * ((base & 0x1FF) + n as u32 & 0x1FF) as usize;
                out.extend(&regs[at..at + 4]);
            }
            out.resize(out.len() + blank(code.constants.len(), 4), 0);
        }
        out
    }
}

/// Which kinds of constant blend factors a draw uses. The host has one
/// constant for all of them.
#[derive(Default)]
struct Constants {
    color: bool,
    alpha: bool,
}

fn blend(control: u32, constants: &mut Constants) -> Option<BlendState> {
    // One, zero, add: a plain write.
    if control & 0x1FFF_1FFF == 0x0001_0001 {
        return None;
    }
    let mut part = |v: u32, alpha: bool| {
        let operation = match bits(v, 5, 3) {
            1 => BlendOperation::Subtract,
            2 => BlendOperation::Min,
            3 => BlendOperation::Max,
            4 => BlendOperation::ReverseSubtract,
            _ => BlendOperation::Add,
        };
        if matches!(operation, BlendOperation::Min | BlendOperation::Max) {
            return BlendComponent { src_factor: BlendFactor::One, dst_factor: BlendFactor::One, operation };
        }
        let mut factor = |f: u32| match f {
            1 => BlendFactor::One,
            4 => BlendFactor::Src,
            5 => BlendFactor::OneMinusSrc,
            6 => BlendFactor::SrcAlpha,
            7 => BlendFactor::OneMinusSrcAlpha,
            8 => BlendFactor::Dst,
            9 => BlendFactor::OneMinusDst,
            10 => BlendFactor::DstAlpha,
            11 => BlendFactor::OneMinusDstAlpha,
            12..=15 => {
                // In the alpha part both kinds are the same.
                constants.color |= !alpha && f < 14;
                constants.alpha |= !alpha && f >= 14;
                if f & 1 == 0 { BlendFactor::Constant } else { BlendFactor::OneMinusConstant }
            }
            16 => BlendFactor::SrcAlphaSaturated,
            _ => BlendFactor::Zero,
        };
        BlendComponent { src_factor: factor(bits(v, 0, 5)), dst_factor: factor(bits(v, 8, 5)), operation }
    };
    Some(BlendState { color: part(control, false), alpha: part(control >> 16, true) })
}

/// Functions are less, equal and greater bits.
fn compare(f: u32) -> CompareFunction {
    [
        CompareFunction::Never,
        CompareFunction::Less,
        CompareFunction::Equal,
        CompareFunction::LessEqual,
        CompareFunction::Greater,
        CompareFunction::NotEqual,
        CompareFunction::GreaterEqual,
        CompareFunction::Always,
    ][f as usize & 7]
}

fn endian(e: Endian) -> u32 {
    (0..6).find(|&n| Endian::new(n) == e).unwrap()
}

fn constant(regs: &[u32], slot: u32) -> &[u32] {
    let at = reg::FETCH + 6 * slot as usize;
    &regs[at..at + 6]
}

fn bytes(words: &[u32]) -> &[u8] {
    // SAFETY: any bytes are valid, and u8 has no alignment.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), words.len() * 4) }
}

fn texture_view(v: &TextureView) -> BindingResource<'_> {
    BindingResource::TextureView(v)
}

fn storage_entry(binding: u32, visibility: ShaderStages, read_only: bool) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Buffer { ty: BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

fn group(d: &Device, layout: &BindGroupLayout, resources: &[BindingResource]) -> BindGroup {
    let entries: Vec<_> = resources.iter().enumerate().map(|(n, r)| BindGroupEntry { binding: n as u32, resource: r.clone() }).collect();
    d.create_bind_group(&BindGroupDescriptor { label: None, layout, entries: &entries })
}

fn module(d: &Device, text: &str) -> ShaderModule {
    d.create_shader_module(ShaderModuleDescriptor { label: None, source: ShaderSource::Wgsl(text.into()) })
}

fn compute(d: &Device, layout: &BindGroupLayout, text: &str, name: &str) -> ComputePipeline {
    let layout = d.create_pipeline_layout(&PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(layout)], immediate_size: 0 });
    d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some(name),
        layout: Some(&layout),
        module: &module(d, text),
        entry_point: Some(name),
        compilation_options: Default::default(),
        cache: None,
    })
}
