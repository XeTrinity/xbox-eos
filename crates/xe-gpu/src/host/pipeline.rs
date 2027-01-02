//! Pipelines for guest draws: the shader text around two translated shaders,
//! and the fixed-function state.

use std::collections::VecDeque;
use std::fmt::Write;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};

use serde::{Deserialize, Serialize};
use wgpu::*;
use xe_probe::Track;

use super::back::{module, storage_entry};
use super::device::STORES;
use super::target::uniform_entry;
use crate::shader::export;
use crate::shader::wgsl::Code;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Shape {
    Polygon,
    /// A polygon with an offset that goes with its slope. The host's own
    /// depth bias would be part of the pipeline, and games change it with
    /// every draw.
    Sloped,
    Rectangle,
    Point,
    Line,
    /// Nothing is drawn: a compute shader does what the vertices write to
    /// memory.
    Stream,
}

/// A pixel shader and what the state adds to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Pixels {
    pub id: u32,
    /// Interpolators passed on, and those that are flat.
    pub interps: u32,
    pub flat: u32,
    /// Where the pixel position goes.
    pub param_gen: Option<u8>,
    pub alpha_test: bool,
    pub alpha_to_mask: bool,
    /// Float depth is kept at half its value.
    pub half_depth: bool,
    /// A bit for each other colour that is added to this one.
    #[serde(default)]
    pub sums: [u8; 4],
}

/// Everything a pipeline is built from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Key {
    pub vertex: u32,
    pub pixels: Option<Pixels>,
    /// Texture constants that are volumes, for each shader.
    pub volumes: [u32; 2],
    pub shape: Shape,
    pub cull: Option<Face>,
    pub cw_front: bool,
    pub samples: u32,
    pub targets: [Option<(TextureFormat, Option<BlendState>, ColorWrites)>; 4],
    pub depth: Option<Depth>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Depth {
    pub format: TextureFormat,
    pub write: bool,
    pub compare: CompareFunction,
    pub front: StencilFaceState,
    pub back: StencilFaceState,
    pub read_mask: u32,
    pub write_mask: u32,
}

pub enum Stages {
    Draw(RenderPipeline),
    Stream(ComputePipeline),
}

pub struct Pipeline {
    pub stages: Stages,
    /// The layout of the textures and samplers.
    pub textures: BindGroupLayout,
}

type Job = (Key, (Arc<Code>, u64), (Arc<Code>, u64), Sender<Pipeline>);

#[derive(Default)]
struct Waiting {
    jobs: VecDeque<Job>,
    over: bool,
}

/// Threads that build pipelines. The first use of one can take the graphics
/// driver a tenth of a second, and a new scene wants dozens at once.
pub struct Builders(Queue);

/// The way to them for other threads.
#[derive(Clone)]
pub struct Queue(Arc<(Mutex<Waiting>, Condvar)>);

impl Builders {
    pub fn new(d: &Device) -> Builders {
        let shared = Arc::new((Mutex::new(Waiting::default()), Condvar::new()));
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get() / 4).clamp(1, 8);
        for n in 0..threads {
            let (shared, d, common) = (shared.clone(), d.clone(), common_layouts(d));
            let work = move || {
                loop {
                    let (key, vs, ps, done) = {
                        let w = shared.0.lock().unwrap();
                        let mut w = shared.1.wait_while(w, |w| w.jobs.is_empty() && !w.over).unwrap();
                        if w.over {
                            return;
                        }
                        w.jobs.pop_front().unwrap()
                    };
                    let _span = xe_probe::span(Track::Builder(n), "Builds a shader");
                    let _ = done.send(build(&d, &common, &key, vs, ps));
                }
            };
            std::thread::Builder::new().name("shaders".into()).spawn(work).expect("a thread to build shaders on");
        }
        Builders(Queue(shared))
    }

    pub fn queue(&self) -> Queue {
        self.0.clone()
    }
}

impl Queue {
    pub fn start(&self, key: Key, vs: (Arc<Code>, u64), ps: (Arc<Code>, u64)) -> Receiver<Pipeline> {
        let (done, pipeline) = channel();
        self.0.0.lock().unwrap().jobs.push_back((key, vs, ps, done));
        self.0.1.notify_one();
        pipeline
    }

    /// Something waits for this one now.
    pub fn hurry(&self, key: &Key) {
        let jobs = &mut self.0.0.lock().unwrap().jobs;
        if let Some(job) = jobs.iter().position(|j| j.0 == *key).and_then(|n| jobs.remove(n)) {
            jobs.push_front(job);
        }
    }
}

impl std::ops::Deref for Builders {
    type Target = Queue;
    fn deref(&self) -> &Queue {
        &self.0
    }
}

impl Drop for Builders {
    fn drop(&mut self) {
        let shared = &self.0.0;
        shared.0.lock().unwrap().over = true;
        shared.1.notify_all();
    }
}

/// What guest shaders reach through group 0: memory, the uniforms and the
/// index list. First for draws, then for [`Shape::Stream`], and last, on
/// cards that have [`STORES`], for draws whose pixels write to memory.
pub fn common_layouts(d: &Device) -> Vec<BindGroupLayout> {
    let (v, c, all) = (ShaderStages::VERTEX, ShaderStages::COMPUTE, ShaderStages::VERTEX_FRAGMENT);
    let mut kinds = vec![(v, v, all, true), (c, c, c, false)];
    if d.features().contains(STORES) {
        kinds.push((v, all, all, false));
    }
    let layout = |(first, memory, uniforms, read_only)| {
        d.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("guest"),
            entries: &[storage_entry(0, memory, read_only), uniform_entry(1, uniforms), storage_entry(2, first, true)],
        })
    };
    kinds.into_iter().map(layout).collect()
}

fn section(name: &str) -> &'static str {
    include_str!("draw.wgsl").split("//#").find_map(|p| p.strip_prefix(name)).unwrap()
}

pub fn text(key: &Key, vs: &Code, ps: &Code, vs_exports: u64, ps_exports: u64) -> String {
    let streams = key.shape == Shape::Stream;
    let mut s = String::from(if streams { "" } else { "enable clip_distances;\n" });
    s += include_str!("formats.wgsl");
    s += include_str!("shader.wgsl");
    let arrays = [("vf", "vec4u", vs.vertex_fetches.len()), ("vt", "Texture", vs.textures.len()), ("pt", "Texture", ps.textures.len())];
    s += "struct Uniforms { scale: vec4f, offset: vec4f, size: vec4f, cscale: vec4f, mode: u32, first: u32, index_offset: u32, alpha_func: u32,\n\
          alpha_ref: vec4f, ucp: array<vec4f, 6>, bools: array<vec4u, 2>, loops: array<vec4u, 8>,\n";
    for (name, kind, n) in arrays.into_iter().chain([("vk", "vec4f", vs.constants.len()), ("pk", "vec4f", ps.constants.len())]) {
        let _ = writeln!(s, "{name}: array<{kind}, {}>,", n.max(1));
    }
    s += "}\n@group(0) @binding(1) var<uniform> u: Uniforms;\n@group(0) @binding(2) var<storage, read> list: array<u32>;\n";
    let (stream, stream_entry) = include_str!("stream.wgsl").split_once("//#").unwrap();
    if streams || ps.stores {
        s += "@group(0) @binding(0) var<storage, read_write> mem: array<atomic<u32>>;\nfn word(n: u32) -> u32 { return atomicLoad(&mem[n]); }\n";
        s += include_str!("encode.wgsl");
        s += stream;
    } else {
        s += "@group(0) @binding(0) var<storage, read> mem: array<u32>;\nfn word(n: u32) -> u32 { return mem[n]; }\n";
    }
    // What the vertices write is a draw of its own.
    s += if streams { "fn send_v() { send(); }\n" } else { "fn send_v() {}\n" };
    s += if ps.stores { "fn send_p() { send(); }\n" } else { "" };
    s += "var<private> m_at: vec4f; var<private> m_data: array<vec4f, 5>; var<private> m_has: u32;\n";
    let mut binding = 0;
    for (k, code, volumes) in [('v', vs, key.volumes[0]), ('p', ps, key.volumes[1])] {
        for (n, slot) in code.textures.iter().enumerate() {
            let kind = if volumes >> slot & 1 != 0 { "texture_3d" } else { "texture_2d_array" };
            let _ = writeln!(s, "@group(1) @binding({binding}) var {k}t{n}: {kind}<f32>;");
            binding += 1;
        }
        for n in 0..code.samplers.len() {
            let _ = writeln!(s, "@group(1) @binding({binding}) var {k}s{n}: sampler;");
            binding += 1;
        }
    }

    s += "var<private> v_index: f32; var<private> v_position: vec4f; var<private> v_misc: vec4f; var<private> killed: bool; var<private> p_depth: vec4f;\n";
    for n in 0..16 {
        let _ = writeln!(s, "var<private> vo{n}: vec4f; var<private> pi{n}: vec4f;");
    }
    s += "var<private> po0: vec4f; var<private> po1: vec4f; var<private> po2: vec4f; var<private> po3: vec4f;\n";
    s += &vs.text;
    s += "fn run(n: u32) {\nv_position = vec4f(0.0, 0.0, 0.0, 1.0); v_misc = vec4f();\n";
    for n in 0..16 {
        let _ = write!(s, "vo{n} = vec4f(); ");
    }
    s += "\nv_index = f32((n + u.index_offset) & 0xFFFFFFu);\nguest_v();\n}\n";
    if streams {
        return s + stream_entry;
    }

    let interps = key.pixels.map_or(0, |p| p.interps);
    let flat = key.pixels.map_or(0, |p| p.flat);
    let varyings: String = (0..interps)
        .map(|n| format!("@location({n}) {}i{n}: vec4f,\n", if flat >> n & 1 != 0 { "@interpolate(flat, first) " } else { "" }))
        .collect();
    let st = format!("@location({interps}) st: vec2f,\n");
    let each = |f: &dyn Fn(u32) -> String| (0..interps).map(f).collect::<String>();
    let _ = writeln!(
        s,
        "struct Out {{ @builtin(position) @invariant pos: vec4f, @builtin(clip_distances) clip: array<f32, 8>,\n{varyings}{st}}}"
    );
    // WGSL has no empty structs.
    let _ = writeln!(s, "struct Held {{ none: f32,\n{}}}", each(&|n| format!("i{n}: vec4f,\n")));
    let _ = writeln!(s, "fn hold() -> Held {{ return Held(0.0, {}); }}", each(&|n| format!("vo{n}, ")));
    let _ = writeln!(s, "fn pass_on(o: ptr<function, Out>, h: Held) {{ {} }}", each(&|n| format!("(*o).i{n} = h.i{n}; ")));
    let _ = writeln!(
        s,
        "fn blend(a: Held, b: Held, c: Held, x: f32, y: f32, z: f32) -> Held {{ return Held(0.0, {}); }}",
        each(&|n| format!("a.i{n} * x + b.i{n} * y + c.i{n} * z, "))
    );
    let _ = writeln!(s, "const HAS_SIZE = {};", vs_exports >> export::POINT_SIZE & 1 != 0);
    s += include_str!("draw.wgsl").split("//#").next().unwrap();
    s += section(match key.shape {
        Shape::Polygon => "polygon",
        Shape::Sloped => "sloped",
        Shape::Rectangle => "rectangle",
        Shape::Point => "point",
        Shape::Line => "line",
        Shape::Stream => unreachable!(),
    });
    let Some(p) = key.pixels else { return s };

    s += &ps.text;
    let depth = ps_exports >> export::DEPTH & 1 != 0 && key.depth.is_some();
    let _ = writeln!(s, "struct In {{ @builtin(position) pos: vec4f, @builtin(front_facing) front: bool,\n{varyings}{st}}}");
    s += "struct Targets {\n";
    let bound = |n: usize| key.targets[n].is_some();
    for n in (0..4).filter(|&n| bound(n)) {
        let _ = writeln!(s, "@location({n}) c{n}: vec4f,");
    }
    if depth {
        s += "@builtin(frag_depth) depth: f32,\n";
    }
    if p.alpha_to_mask {
        s += "@builtin(sample_mask) mask: u32,\n";
    }
    let some = depth || p.alpha_to_mask || (0..4).any(bound);
    s += if some { "}\n@fragment\nfn pixel(in: In) -> Targets {\n" } else { "none: f32 }\n@fragment\nfn pixel(in: In) {\n" };
    s += &each(&|n| format!("pi{n} = in.i{n}; "));
    if let Some(n) = p.param_gen.filter(|&n| n < 16) {
        // Position with the facing and point flags in the signs.
        let sprite = key.shape == Shape::Point;
        let x = if matches!(key.shape, Shape::Polygon | Shape::Sloped) { "select(-at.x, at.x, in.front)" } else { "at.x" };
        let _ = write!(
            s,
            "let at = floor(in.pos.xy); pi{n} = vec4f({x}, {}at.y, {});",
            if sprite { "-" } else { "" },
            if sprite { "in.st" } else { "0.0, 0.0" }
        );
    }
    s += "\nguest_p();\n";
    if ps.stores {
        s += "send_p();\n";
    }
    if ps.kills {
        s += "if killed { discard; }\n";
    }
    if p.alpha_test {
        s += "if !((u.alpha_func & 1u) != 0u && po0.w < u.alpha_ref.x || (u.alpha_func & 2u) != 0u && po0.w == u.alpha_ref.x || \
              (u.alpha_func & 4u) != 0u && po0.w > u.alpha_ref.x) { discard; }\n";
    }
    if some {
        s += "var o: Targets;\n";
    }
    for n in (0..4).filter(|&n| bound(n)) {
        let _ = writeln!(s, "o.c{n} = po{n} * u.cscale[{n}];");
        // The host would limit each to what the surface can hold.
        let unit = key.targets[n]
            .is_some_and(|t| matches!(t.0, TextureFormat::Rgba8Unorm | TextureFormat::Rgba16Unorm | TextureFormat::Rgb10a2Unorm));
        let limited = |v: String| if unit { format!("saturate({v})") } else { v };
        if p.sums[n] != 0 {
            let _ = writeln!(s, "o.c{n} = {};", limited(format!("o.c{n}")));
        }
        for k in (0..4).filter(|k| p.sums[n] >> k & 1 != 0) {
            let _ = writeln!(s, "o.c{n} += {};", limited(format!("po{k} * u.cscale[{k}]")));
        }
    }
    if depth {
        s += if p.half_depth { "o.depth = 0.5 * max(p_depth.x, 0.0);\n" } else { "o.depth = clamp(p_depth.x, 0.0, 1.0);\n" };
    }
    if p.alpha_to_mask {
        let _ = writeln!(s, "o.mask = (1u << u32(clamp(po0.w, 0.0, 1.0) * {}.0 + 0.5)) - 1u;", key.samples);
        if key.samples == 2 {
            // The host has the lower sample first.
            s += "o.mask = (o.mask & 1u) << 1u | o.mask >> 1u & 1u;\n";
        }
    }
    s + if some { "return o;\n}\n" } else { "}\n" }
}

fn build(d: &Device, common: &[BindGroupLayout], key: &Key, vs: (Arc<Code>, u64), ps: (Arc<Code>, u64)) -> Pipeline {
    let module = module(d, &text(key, &vs.0, &ps.0, vs.1, ps.1));
    let streams = key.shape == Shape::Stream;
    let first = if streams { ShaderStages::COMPUTE } else { ShaderStages::VERTEX };
    let mut entries = Vec::new();
    for (visibility, code, volumes) in [(first, &vs.0, key.volumes[0]), (ShaderStages::FRAGMENT, &ps.0, key.volumes[1])] {
        let mut add = |ty| {
            entries.push(BindGroupLayoutEntry { binding: entries.len() as u32, visibility, ty, count: None });
        };
        for slot in &code.textures {
            add(BindingType::Texture {
                sample_type: TextureSampleType::Float { filterable: true },
                view_dimension: if volumes >> slot & 1 != 0 { TextureViewDimension::D3 } else { TextureViewDimension::D2Array },
                multisampled: false,
            });
        }
        for _ in &code.samplers {
            add(BindingType::Sampler(SamplerBindingType::Filtering));
        }
    }
    let textures = d.create_bind_group_layout(&BindGroupLayoutDescriptor { label: None, entries: &entries });
    let layout = d.create_pipeline_layout(&PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&common[if ps.0.stores { 2 } else { streams as usize }]), Some(&textures)],
        immediate_size: 0,
    });
    if streams {
        let pipeline = d.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("stream"),
            layout: Some(&layout),
            module: &module,
            entry_point: Some("stream"),
            compilation_options: Default::default(),
            cache: None,
        });
        return Pipeline { stages: Stages::Stream(pipeline), textures };
    }
    let targets = key.targets.map(|t| t.map(|(format, blend, write_mask)| ColorTargetState { format, blend, write_mask }));
    let count = targets.iter().rposition(|t| t.is_some()).map_or(0, |n| n + 1);
    let pipeline = d.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("draw"),
        layout: Some(&layout),
        vertex: VertexState { module: &module, entry_point: Some("vertex"), compilation_options: Default::default(), buffers: &[] },
        primitive: PrimitiveState {
            front_face: if key.cw_front { FrontFace::Cw } else { FrontFace::Ccw },
            cull_mode: key.cull,
            unclipped_depth: true,
            ..Default::default()
        },
        depth_stencil: key.depth.map(|k| DepthStencilState {
            format: k.format,
            depth_write_enabled: Some(k.write),
            depth_compare: Some(k.compare),
            stencil: StencilState { front: k.front, back: k.back, read_mask: k.read_mask, write_mask: k.write_mask },
            bias: Default::default(),
        }),
        multisample: MultisampleState { count: key.samples, ..Default::default() },
        fragment: key.pixels.map(|_| FragmentState {
            module: &module,
            entry_point: Some("pixel"),
            compilation_options: Default::default(),
            targets: &targets[..count],
        }),
        multiview_mask: None,
        cache: None,
    });
    Pipeline { stages: Stages::Draw(pipeline), textures }
}
