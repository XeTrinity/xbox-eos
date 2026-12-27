//! The thread that talks to the graphics card.
//!
//! It gets everything it needs in [`Batch`]es, in order, and never looks at
//! guest memory or registers: those have moved on by the time it draws.

use std::collections::{HashMap, VecDeque};
use std::ops::Range;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Receiver, Sender, SyncSender, TryRecvError, channel, sync_channel};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rustc_hash::FxHashMap;
use wgpu::*;
use xe_probe::Track;

use super::clock::Clock;
use super::pages::Copies;
use super::pipeline::{self, Pipeline, Shape, Stages};
use super::target::{self, Targets};
use super::texture::Textures;
use super::{Card, MEMORY};
use crate::edram::TILES;

const EDRAM: u64 = TILES as u64 * 80 * 16 * 4;
/// Most uniform data a shader sees at once.
const WINDOW: u64 = 64 << 10;
const UNIFORMS: usize = 8 << 20;
/// Most vertex indices between submissions.
const INDICES: usize = 4 << 20;
const QUERIES: u32 = 1024;
/// Submissions that may wait for the thread that hands them to the card. That
/// has another one, and one is being recorded: four with an eighth of
/// [`PASSES`] each, and the card has the other half.
const SUBMISSIONS: usize = 2;
/// Most passes the card may have left to do. wgpu gives each two command
/// buffers, and Intel's driver on Linux was seen to run out of room for those
/// at about 8000 passes, however much memory there is.
const PASSES: usize = 4096;
/// Which of a draw's uniform words is the place of its first index.
pub const FIRST: usize = 17;
/// Vertices in a workgroup of `stream.wgsl`.
const STREAMED: u32 = 64;

/// A stretch of work, and the data it refers to by ranges.
#[derive(Default)]
pub struct Batch {
    pub work: Vec<Work>,
    pub words: Vec<u32>,
    pub bytes: Vec<u8>,
    /// Pieces of memory, as start and length.
    pub spans: Vec<(usize, usize)>,
    pub slots: Vec<Slot>,
}

pub enum Work {
    /// Memory has new content there.
    Write {
        at: usize,
        data: Range<usize>,
    },
    /// The next pipeline, once it is built.
    Pipeline(Receiver<Pipeline>),
    Draw(Box<Draw>),
    /// Copy from a surface to memory.
    Resolve {
        from: target::Key,
        rows: (u32, u32),
        to: Range<usize>,
        words: Range<usize>,
        groups: (u32, u32),
    },
    /// Clear part of a surface.
    Fill {
        key: target::Key,
        rows: (u32, u32),
        /// These rows over all their width.
        across: bool,
        words: Range<usize>,
        groups: (u32, u32),
    },
    /// Samples count from here on.
    Count,
    CountFrom(u32),
    /// Reply how many samples have passed, without waiting for it.
    Report(Sender<Coming>),
    Copy(Range<usize>, Sender<Coming>),
    LoadEdram(Vec<u32>),
    Show {
        from: (usize, usize),
        words: Range<usize>,
        groups: (u32, u32),
        picture: TextureView,
        done: Box<dyn FnOnce() + Send>,
    },
    /// Do not sit on what has been recorded.
    Submit,
    Read(What, Sender<Vec<u8>>),
    /// Reply when the card has done everything.
    Wait(Sender<Vec<u8>>),
    #[cfg(test)]
    Touch(target::Key, (u32, u32)),
}

/// Something that will be in `buffer` after a submission.
pub struct Coming {
    pub buffer: Buffer,
    pub submission: SubmissionIndex,
    /// Says when it can be read.
    pub mapped: Receiver<()>,
}

impl Coming {
    pub fn arrive(card: &Card, coming: Receiver<Coming>) -> Coming {
        let c = coming.recv().expect("the drawing threads have stopped");
        let wait = PollType::Wait { submission_index: Some(c.submission.clone()), timeout: None };
        card.device.poll(wait).expect("waiting for the graphics card");
        c.mapped.recv().expect("reading back from the graphics card");
        c
    }
}

/// What to read back from the card.
pub enum What {
    Memory(Vec<Range<usize>>),
    Edram,
    Passed,
}

pub struct Draw {
    pub pipeline: usize,
    /// Leave it out if the pipeline is not built yet.
    pub optional: bool,
    /// What is in memory makes no difference to it.
    pub constant_result: bool,
    pub shape: Shape,
    pub colors: [Option<target::Key>; 4],
    pub depth: Option<target::Key>,
    /// Which depth to test against where only its bits are left, see
    /// [`Targets::acquire`].
    pub high_depth: Option<bool>,
    /// Left, top, right, bottom in pixels.
    pub clip: [u32; 4],
    pub constant: Color,
    pub stencil: u32,
    pub indices: Range<usize>,
    pub uniforms: Range<usize>,
    /// The memory its vertices are in.
    pub vertices: Range<usize>,
    /// Memory it may write to.
    pub streams: Range<usize>,
    /// Its pixels write to memory.
    pub stores: bool,
    /// What to bind for its textures and samplers.
    pub slots: Range<usize>,
}

pub enum Slot {
    /// A fetch constant.
    Texture([u32; 6]),
    /// Nothing there; whether it should be a volume.
    Blank(bool),
    Sampler([u32; 5]),
}

/// What recording commands takes. Uniforms and indices collect here and are
/// uploaded when the commands are submitted.
pub(crate) struct Core {
    pub card: Card,
    pub mem: Buffer,
    pub edram: Buffer,
    /// For each word of EDRAM the depth that was last stored there, as exact
    /// as the host had it. Out of date where it does not round to that word,
    /// and set aside where it is negative: that word was cleared since.
    pub depths: Buffer,
    uniforms: Buffer,
    indices: Buffer,
    next: Submission,
    orders: Option<SyncSender<Order>>,
    spare: Receiver<Submission>,
    thread: Option<JoinHandle<()>>,
    /// Commands that go before those of `main`.
    early: Option<CommandEncoder>,
    main: Option<CommandEncoder>,
    /// The pass being recorded into `main`, and what it draws to.
    pass: Option<(Attachments, RenderPass<'static>)>,
    pub copies: Copies,
    /// Counts submissions.
    pub batch: u64,
    /// At most how many passes were recorded since the last submission.
    passes: usize,
    /// Memory that commands in `main` write.
    pub resolved: Vec<Range<usize>>,
    /// There once a game has asked how many samples passed.
    counter: Option<Counter>,
    /// What to count from when there is no counter yet.
    count_from: u32,
    /// Time spent waiting for the card since [`Core::worked`].
    waited: Duration,
    /// Draws, and the passes they are in, since the last submission.
    drawn: [u64; 2],
}

/// Counts the samples that pass, one query for each render pass.
struct Counter {
    queries: QuerySet,
    used: u32,
    counts: Buffer,
    total: Buffer,
    tally: (BindGroupLayout, ComputePipeline),
}

type Attachments = ([Option<usize>; 4], Option<usize>);

impl Core {
    fn new(card: Card) -> Core {
        let buffer = |label, size, usage| {
            card.device.create_buffer(&BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false })
        };
        let copy = BufferUsages::COPY_DST | BufferUsages::COPY_SRC;
        let uniforms = buffer("uniforms", UNIFORMS as u64 + WINDOW, BufferUsages::UNIFORM | BufferUsages::COPY_DST);
        let indices = buffer("indices", INDICES as u64 * 4, BufferUsages::INDEX | BufferUsages::STORAGE | BufferUsages::COPY_DST);
        let (orders, theirs) = sync_channel(SUBMISSIONS);
        let (done, spare) = channel();
        let s = Submitter {
            clock: Clock::new(&card),
            card: card.clone(),
            uniforms: uniforms.clone(),
            indices: indices.clone(),
            unfinished: VecDeque::new(),
        };
        let thread =
            std::thread::Builder::new().name("submitting".into()).spawn(move || s.run(theirs, done)).expect("a thread to submit on");
        Core {
            mem: buffer("memory", MEMORY, BufferUsages::STORAGE | copy),
            edram: buffer("edram", EDRAM, BufferUsages::STORAGE | copy),
            depths: buffer("depths", EDRAM, BufferUsages::STORAGE | copy),
            uniforms,
            indices,
            next: Submission::default(),
            orders: Some(orders),
            spare,
            thread: Some(thread),
            early: None,
            main: None,
            pass: None,
            copies: Copies::new(MEMORY as usize),
            batch: 1,
            passes: 0,
            resolved: Vec::new(),
            counter: None,
            count_from: 0,
            waited: Duration::ZERO,
            drawn: [0; 2],
            card,
        }
    }

    /// Memory has new content at `at`.
    fn write(&mut self, at: usize, data: &[u8]) {
        // Writes happen before everything not yet submitted, which may
        // still need what is there now.
        if self.copies.uses(at, data.len(), self.batch) {
            self.submit();
        }
        let mem = self.mem.clone();
        self.put(&mem, at, data);
        self.copies.change(at, data.len());
    }

    /// Commands recorded since the last submission read this memory. Call
    /// after anything that may submit.
    pub fn using(&mut self, at: usize, len: usize) {
        self.copies.using(at, len, self.batch);
    }

    /// Commands recorded since the last submission write this memory.
    fn writing(&mut self, r: Range<usize>) {
        self.using(r.start, r.len());
        self.copies.change(r.start, r.len());
        if !self.resolved.contains(&r) {
            self.resolved.push(r);
        }
    }

    fn end_pass(&mut self) {
        if let Some((_, mut pass)) = self.pass.take()
            && self.counter.is_some()
        {
            pass.end_occlusion_query();
        }
    }

    /// Add up what has been counted.
    fn tally(&mut self) {
        self.end_pass();
        self.room(0);
        let Some(used) = self.counter.as_mut().map(|c| std::mem::take(&mut c.used)) else { return };
        if used == 0 {
            return;
        }
        let offset = self.uniform(&[used]);
        self.main();
        let c = self.counter.as_ref().unwrap();
        let (layout, pipeline) = &c.tally;
        let resources = [c.counts.as_entire_binding(), self.window(), c.total.as_entire_binding()];
        let bind = group(&self.card.device, layout, &resources);
        let e = self.main.as_mut().unwrap();
        e.resolve_query_set(&c.queries, 0..used, &c.counts, 0);
        let mut pass = e.begin_compute_pass(&Default::default());
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind, &[offset]);
        pass.dispatch_workgroups(1, 1, 1);
    }

    /// Draws only count once this has been called.
    fn start_counting(&mut self) {
        if self.counter.is_some() {
            return;
        }
        self.end_pass();
        let d = &self.card.device;
        let c = ShaderStages::COMPUTE;
        let layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: None,
            entries: &[storage_entry(0, c, true), target::uniform_entry(1, c), storage_entry(2, c, false)],
        });
        let pipeline = compute(d, &layout, include_str!("tally.wgsl"), "tally");
        let buffer = |label, size, usage| d.create_buffer(&BufferDescriptor { label: Some(label), size, usage, mapped_at_creation: false });
        let total = buffer("total", 4, BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST);
        let queries = d.create_query_set(&QuerySetDescriptor { label: None, ty: QueryType::Occlusion, count: QUERIES });
        let counts = buffer("counts", QUERIES as u64 * 8, BufferUsages::QUERY_RESOLVE | BufferUsages::STORAGE);
        self.put(&total, 0, &self.count_from.to_le_bytes());
        self.counter = Some(Counter { queries, used: 0, counts, total, tally: (layout, pipeline) });
    }

    /// Have the card send the number of samples so far with the next
    /// submission.
    fn report(&mut self, reply: Sender<Coming>) {
        self.tally();
        let total = self.counter.as_ref().unwrap().total.clone();
        self.copy(&total, std::slice::from_ref(&(0..4)), reply);
    }

    fn copy(&mut self, from: &Buffer, parts: &[Range<usize>], reply: Sender<Coming>) {
        let buffer = self.card.device.create_buffer(&BufferDescriptor {
            label: Some("copy"),
            size: parts.iter().map(|r| r.len() as u64).sum(),
            usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let e = self.main();
        let mut at = 0;
        for r in parts {
            e.copy_buffer_to_buffer(from, r.start as u64, &buffer, at, Some(r.len() as u64));
            at += r.len() as u64;
        }
        self.next.copies.push((buffer, reply));
    }

    fn passed(&mut self) -> Vec<u8> {
        self.tally();
        match self.counter.as_ref().map(|c| c.total.clone()) {
            Some(total) => self.read(&total, &[0..4]),
            None => self.count_from.to_le_bytes().to_vec(),
        }
    }

    pub fn main(&mut self) -> &mut CommandEncoder {
        self.end_pass();
        self.passes += 1;
        self.main.get_or_insert_with(|| self.card.device.create_command_encoder(&Default::default()))
    }

    pub fn early(&mut self) -> &mut CommandEncoder {
        self.passes += 1;
        self.early.get_or_insert_with(|| self.card.device.create_command_encoder(&Default::default()))
    }

    /// Submit now unless there is room for one more operation with this
    /// many indices. Uniforms are only good until the next submission, so
    /// this must come before an operation makes any.
    fn room(&mut self, indices: usize) {
        let full = self.next.uniforms.len() * 4 > UNIFORMS - (1 << 20) || self.next.indices.len() + indices > INDICES;
        if full || self.passes >= PASSES / 8 {
            self.submit();
        }
    }

    /// Where the words are, as an offset of [`Core::window`].
    pub fn uniform(&mut self, words: &[u32]) -> u32 {
        let data = &mut self.next.uniforms;
        let at = data.len().next_multiple_of(64);
        data.resize(at, 0);
        data.extend_from_slice(words);
        assert!(data.len() * 4 <= UNIFORMS);
        at as u32 * 4
    }

    pub fn window(&self) -> BindingResource<'_> {
        BindingResource::Buffer(BufferBinding { buffer: &self.uniforms, offset: 0, size: BufferSize::new(WINDOW) })
    }

    /// Count the time since then as work, except for the waits.
    fn worked(&mut self, since: Instant) {
        let now = Instant::now();
        xe_probe::record(Track::Drawing, "Records draws", since, now);
        let worked = (now - since).saturating_sub(std::mem::take(&mut self.waited));
        self.card.timings.drawing_nanos.fetch_add(worked.as_nanos() as u64, Relaxed);
    }

    fn waited(&mut self, since: Instant, what: &'static str) {
        let now = Instant::now();
        xe_probe::record(Track::Drawing, what, since, now);
        self.waited += now - since;
    }

    /// Have something written before everything not yet submitted.
    fn put(&mut self, to: &Buffer, at: usize, data: &[u8]) {
        let next = &mut self.next;
        let from = next.bytes.len();
        next.bytes.extend_from_slice(data);
        next.writes.push((to.clone(), at, from..next.bytes.len()));
    }

    fn submit(&mut self) {
        self.submit_then(None);
    }

    fn submit_then(&mut self, done: Option<Box<dyn FnOnce() + Send>>) {
        self.end_pass();
        if self.early.is_none() && self.main.is_none() {
            if let Some(done) = done {
                done();
            }
            return;
        }
        let next = self.spare.try_recv().unwrap_or_default();
        let mut s = std::mem::replace(&mut self.next, next);
        s.commands = [self.early.take(), self.main.take()];
        s.passes = std::mem::take(&mut self.passes);
        s.done = done;
        let [draws, passes] = std::mem::take(&mut self.drawn);
        let t = &self.card.timings;
        t.draws.fetch_add(draws, Relaxed);
        t.passes.fetch_add(passes, Relaxed);
        t.sent_bytes.fetch_add((s.bytes.len() + 4 * (s.uniforms.len() + s.indices.len())) as u64, Relaxed);
        self.order(Order::Submit(s));
        self.batch += 1;
        self.resolved.clear();
    }

    /// This waits when the submitting thread is far behind.
    fn order(&mut self, order: Order) {
        let t = Instant::now();
        self.orders.as_ref().unwrap().send(order).expect("the submitting thread has stopped");
        self.waited(t, "Waits for the submitting thread");
    }

    fn wait(&mut self) {
        self.submit();
        let (reply, answer) = channel();
        self.order(Order::Wait(reply));
        let t = Instant::now();
        answer.recv().expect("the submitting thread has stopped");
        self.waited(t, "Waits for the card");
    }

    /// Submit, and read ranges of a buffer once that is done.
    fn read(&mut self, buffer: &Buffer, ranges: &[Range<usize>]) -> Vec<u8> {
        let (reply, coming) = channel();
        self.copy(buffer, ranges, reply);
        self.submit();
        let t = Instant::now();
        let c = Coming::arrive(&self.card, coming);
        self.waited(t, "Waits for the card");
        c.buffer.get_mapped_range(..).expect("reading back from the graphics card").to_vec()
    }

    fn dispatch(
        &mut self,
        (layout, pipeline): &(BindGroupLayout, ComputePipeline),
        words: &[u32],
        last: Option<BindingResource>,
        groups: (u32, u32),
    ) {
        let offset = self.uniform(words);
        self.main();
        let mut resources = vec![self.edram.as_entire_binding(), self.window()];
        resources.extend(last);
        let bind = group(&self.card.device, layout, &resources);
        let mut pass = self.main.as_mut().unwrap().begin_compute_pass(&Default::default());
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind, &[offset]);
        pass.dispatch_workgroups(groups.0, groups.1, 1);
    }
}

pub(crate) struct Back {
    core: Core,
    targets: Targets,
    textures: Textures,
    pipelines: Vec<Result<Pipeline, Receiver<Pipeline>>>,
    /// One for each of [`pipeline::common_layouts`].
    binds: Vec<BindGroup>,
    /// Textures and samplers, by pipeline and their numbers.
    groups: FxHashMap<Vec<u64>, BindGroup>,
    /// The key of the group being looked for.
    wanted: Vec<u64>,
    /// Stands in for textures that are not there: flat and volume.
    blank: [TextureView; 2],
    resolve: (BindGroupLayout, ComputePipeline),
    fill: (BindGroupLayout, ComputePipeline),
    scanout: Option<(BindGroupLayout, ComputePipeline)>,
}

impl Back {
    pub fn new(card: Card) -> Back {
        let core = Core::new(card);
        let d = &core.card.device;
        let binds = pipeline::common_layouts(d)
            .iter()
            .map(|common| group(d, common, &[core.mem.as_entire_binding(), core.window(), core.indices.as_entire_binding()]))
            .collect();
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
        let (c, uniform) = (ShaderStages::COMPUTE, target::uniform_entry(1, ShaderStages::COMPUTE));
        let program = |entries: &[BindGroupLayoutEntry], text: &str, name: &str| {
            let layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor { label: None, entries });
            let p = compute(d, &layout, &[include_str!("formats.wgsl"), text].concat(), name);
            (layout, p)
        };
        Back {
            resolve: program(
                &[storage_entry(0, c, true), uniform, storage_entry(2, c, false)],
                concat!(include_str!("encode.wgsl"), include_str!("resolve.wgsl")),
                "resolve",
            ),
            fill: program(&[storage_entry(0, c, false), uniform, storage_entry(2, c, false)], include_str!("fill.wgsl"), "fill"),
            targets: Targets::new(d),
            textures: Textures::default(),
            pipelines: Vec::new(),
            groups: HashMap::default(),
            wanted: Vec::new(),
            scanout: None,
            binds,
            blank,
            core,
        }
    }

    /// Work until nobody can send any more. Batches go back when done.
    pub fn run(mut self, batches: Receiver<Batch>, spare: Sender<Batch>) {
        let mut waiting = false;
        loop {
            let next = match batches.try_recv() {
                Err(TryRecvError::Empty) => {
                    // Many small submissions take far longer than a big one.
                    if std::mem::take(&mut waiting) {
                        let began = Instant::now();
                        self.core.submit();
                        self.core.worked(began);
                    }
                    batches.recv().ok()
                }
                r => r.ok(),
            };
            let Some(mut b) = next else { return };
            let began = Instant::now();
            let mut work = std::mem::take(&mut b.work);
            for w in work.drain(..) {
                waiting |= matches!(w, Work::Submit);
                self.work(w, &mut b);
            }
            b.work = work;
            b.words.clear();
            b.bytes.clear();
            b.spans.clear();
            b.slots.clear();
            self.core.worked(began);
            let _ = spare.send(b);
        }
    }

    fn work(&mut self, w: Work, b: &mut Batch) {
        let f = &mut self.core;
        match w {
            Work::Write { at, data } => f.write(at, &b.bytes[data]),
            Work::Pipeline(p) => self.pipelines.push(Err(p)),
            Work::Draw(d) => self.draw(&d, b),
            Work::Resolve { from, rows, to, words, groups } => {
                f.room(0);
                self.targets.flush(f, from, rows);
                let mem = f.mem.clone();
                f.dispatch(&self.resolve, &b.words[words], Some(mem.as_entire_binding()), groups);
                f.writing(to);
            }
            Work::Fill { key, rows, across, words, groups } => {
                f.room(0);
                self.targets.replace(f, key, rows, across);
                let depths = f.depths.clone();
                f.dispatch(&self.fill, &b.words[words], Some(depths.as_entire_binding()), groups);
            }
            Work::Count => f.start_counting(),
            Work::CountFrom(n) => {
                f.submit();
                f.count_from = n;
                if let Some(c) = &mut f.counter {
                    c.used = 0;
                    let total = c.total.clone();
                    f.put(&total, 0, &n.to_le_bytes());
                }
            }
            Work::Report(reply) => f.report(reply),
            Work::Copy(part, reply) => {
                let mem = f.mem.clone();
                f.using(part.start, part.len());
                f.copy(&mem, std::slice::from_ref(&part), reply);
            }
            Work::LoadEdram(words) => {
                let mut data = vec![0; 4 * words.len()];
                data.as_chunks_mut().0.iter_mut().zip(&words).for_each(|(b, w)| *b = w.to_le_bytes());
                f.submit();
                self.targets.forget();
                let edram = f.edram.clone();
                f.put(&edram, 0, &data);
                // So that a run from a saved state repeats.
                let depths = f.depths.clone();
                f.main().clear_buffer(&depths, 0, None);
            }
            Work::Show { from, words, groups, picture, done } => self.show(from, &b.words[words], groups, &picture, done),
            Work::Submit => (),
            Work::Read(what, reply) => {
                let data = match what {
                    What::Memory(ranges) => {
                        let mem = f.mem.clone();
                        f.read(&mem, &ranges)
                    }
                    What::Edram => {
                        f.room(0);
                        self.targets.flush_all(f);
                        let edram = f.edram.clone();
                        f.read(&edram, std::slice::from_ref(&(0..EDRAM as usize)))
                    }
                    What::Passed => f.passed(),
                };
                let _ = reply.send(data);
            }
            Work::Wait(reply) => {
                f.wait();
                let _ = reply.send(Vec::new());
            }
            #[cfg(test)]
            Work::Touch(key, rows) => {
                self.targets.acquire(f, key, rows, None);
            }
        }
    }

    fn draw(&mut self, d: &Draw, b: &mut Batch) {
        let f = &mut self.core;
        let pipe = &mut self.pipelines[d.pipeline];
        if let Err(coming) = pipe {
            let t = Instant::now();
            let built = match coming.try_recv() {
                Err(TryRecvError::Empty) if d.optional => {
                    f.card.timings.left_out.fetch_add(1, Relaxed);
                    return;
                }
                Err(TryRecvError::Empty) => coming.recv().ok(),
                r => r.ok(),
            };
            *pipe = Ok(built.expect("the shader threads have stopped"));
            f.card.timings.pipelines.fetch_add(1, Relaxed);
            let now = Instant::now();
            xe_probe::record(Track::Drawing, "Waits for a shader", t, now);
            f.card.timings.pipeline_nanos.fetch_add((now - t).as_nanos() as u64, Relaxed);
        }
        if f.counter.as_ref().is_some_and(|c| c.used == QUERIES) {
            f.tally();
        }
        f.room(d.indices.len());
        for &(at, len) in &b.spans[d.vertices.clone()] {
            f.using(at, len);
        }

        let slots = &b.slots[d.slots.clone()];
        self.wanted.clear();
        self.wanted.push(d.pipeline as u64);
        for s in slots {
            self.wanted.push(match s {
                Slot::Texture(c) => self.textures.get(f, c),
                Slot::Blank(_) => 0,
                Slot::Sampler(k) => self.textures.sampler(&f.card.device, *k).1,
            });
        }

        let mut attachments: Attachments = ([None; 4], None);
        let rows = (d.clip[1], d.clip[3]);
        let open = f.pass.as_ref().map(|p| p.0);
        for (to, key) in attachments.0.iter_mut().zip(&d.colors) {
            *to = key.map(|key| self.targets.acquire(f, key, rows, None));
        }
        attachments.1 = d.depth.map(|key| self.targets.acquire(f, key, rows, d.high_depth));

        let Ok(pipe) = &self.pipelines[d.pipeline] else { unreachable!() };
        if std::mem::take(&mut self.textures.dropped) || self.groups.len() > 4096 {
            self.groups.clear();
        }
        if !self.groups.contains_key(&self.wanted) {
            let samplers: Vec<Sampler> = slots
                .iter()
                .filter_map(|s| if let Slot::Sampler(k) = s { Some(self.textures.sampler(&f.card.device, *k).0) } else { None })
                .collect();
            let mut samplers = samplers.iter();
            let entries: Vec<BindingResource> = slots
                .iter()
                .map(|s| match s {
                    Slot::Texture(c) => texture_view(self.textures.view(c)),
                    Slot::Blank(volume) => texture_view(&self.blank[*volume as usize]),
                    Slot::Sampler(_) => BindingResource::Sampler(samplers.next().unwrap()),
                })
                .collect();
            self.groups.insert(self.wanted.clone(), group(&f.card.device, &pipe.textures, &entries));
        }
        let binds = &self.groups[&self.wanted];

        let first = f.next.indices.len() as u32;
        f.next.indices.extend_from_slice(&b.words[d.indices.clone()]);
        let uniforms = &mut b.words[d.uniforms.clone()];
        uniforms[FIRST] = first;
        let at = f.uniform(uniforms);

        let pipeline = match &pipe.stages {
            Stages::Draw(p) => p,
            Stages::Stream(p) => {
                let mut pass = f.main().begin_compute_pass(&Default::default());
                pass.set_pipeline(p);
                pass.set_bind_group(0, &self.binds[1], &[at]);
                pass.set_bind_group(1, binds, &[]);
                pass.dispatch_workgroups((d.indices.len() as u32).div_ceil(STREAMED), 1, 1);
                drop(pass);
                b.spans[d.streams.clone()].iter().for_each(|&(at, len)| f.writing(at..at + len));
                return;
            }
        };
        // Within a pass nothing makes a draw wait for the memory another writes.
        if d.stores || open != Some(attachments) || f.pass.is_none() {
            let colors = attachments.0.map(|t| t.map(|t| self.targets.view(t)));
            let count = colors.iter().rposition(|t| t.is_some()).map_or(0, |n| n + 1);
            let depth = attachments.1.map(|t| self.targets.view(t));
            f.main();
            let queries = f.counter.as_ref().map(|c| &c.queries);
            let mut pass = target::begin(f.main.as_mut().unwrap(), &colors[..count], depth, queries).forget_lifetime();
            if let Some(c) = &mut f.counter {
                pass.begin_occlusion_query(c.used);
                c.used += 1;
            }
            f.pass = Some((attachments, pass));
            f.drawn[1] += 1;
        }
        f.drawn[0] += 1;
        let pass = &mut f.pass.as_mut().unwrap().1;
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &self.binds[if d.stores { 2 } else { 0 }], &[at]);
        pass.set_bind_group(1, binds, &[]);
        let c = d.clip;
        pass.set_scissor_rect(c[0], c[1], c[2] - c[0], c[3] - c[1]);
        pass.set_blend_constant(d.constant);
        pass.set_stencil_reference(d.stencil);
        let n = d.indices.len() as u32;
        if d.shape == Shape::Polygon {
            pass.set_index_buffer(f.indices.slice(..), IndexFormat::Uint32);
            pass.draw_indexed(first..first + n, 0, 0..1);
        } else {
            pass.draw(0..if d.shape == Shape::Sloped { n } else { 2 * n }, 0..1);
        }
        if d.stores {
            f.end_pass();
            b.spans[d.streams.clone()].iter().for_each(|&(at, len)| f.writing(at..at + len));
        }
    }

    fn show(&mut self, from: (usize, usize), words: &[u32], groups: (u32, u32), picture: &TextureView, done: Box<dyn FnOnce() + Send>) {
        let f = &mut self.core;
        f.room(0);
        f.using(from.0, from.1);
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
        let offset = f.uniform(words);
        let bind = group(&f.card.device, layout, &[f.mem.as_entire_binding(), f.window(), texture_view(picture)]);
        let mut pass = f.main().begin_compute_pass(&Default::default());
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &bind, &[offset]);
        pass.dispatch_workgroups(groups.0, groups.1, 1);
        drop(pass);
        f.submit_then(Some(done));
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        self.orders = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// What goes to the card together: first the writes, then the commands.
#[derive(Default)]
struct Submission {
    writes: Vec<(Buffer, usize, Range<usize>)>,
    bytes: Vec<u8>,
    uniforms: Vec<u32>,
    indices: Vec<u32>,
    commands: [Option<CommandEncoder>; 2],
    passes: usize,
    copies: Vec<(Buffer, Sender<Coming>)>,
    done: Option<Box<dyn FnOnce() + Send>>,
}

enum Order {
    Submit(Submission),
    Wait(Sender<()>),
}

/// The thread that submits. wgpu translates a pass for the driver only when
/// its commands are finished, which takes about as long as recording it.
struct Submitter {
    card: Card,
    uniforms: Buffer,
    indices: Buffer,
    /// Submissions the card may still be working on, and their passes.
    unfinished: VecDeque<(SubmissionIndex, usize)>,
    clock: Option<Clock>,
}

impl Submitter {
    fn run(mut self, orders: Receiver<Order>, spare: Sender<Submission>) {
        for order in orders {
            match order {
                Order::Submit(mut s) => {
                    self.submit(&mut s);
                    let _ = spare.send(s);
                }
                Order::Wait(reply) => {
                    self.card.wait();
                    let _ = reply.send(());
                }
            }
        }
    }

    fn submit(&mut self, s: &mut Submission) {
        let began = Instant::now();
        for (to, at, data) in s.writes.drain(..) {
            self.card.queue.write_buffer(&to, at as u64, &s.bytes[data]);
        }
        s.bytes.clear();
        s.bytes.shrink_to(16 << 20);
        for (buffer, data) in [(&self.uniforms, &mut s.uniforms), (&self.indices, &mut s.indices)] {
            if !data.is_empty() {
                self.card.queue.write_buffer(buffer, 0, bytes(data));
                data.clear();
            }
        }
        let clock = self.clock.as_mut().filter(|_| self.card.timings.measure.load(Relaxed));
        let (before, after, times) =
            clock.map(|c| c.around(&self.card.device)).map_or((None, None, None), |(b, a, t)| (Some(b), Some(a), Some(t)));
        let commands = std::mem::take(&mut s.commands).into_iter().flatten().map(CommandEncoder::finish);
        let submission = self.card.queue.submit(before.into_iter().chain(commands).chain(after));
        if let (Some(clock), Some(times)) = (&self.clock, times) {
            clock.collect(&self.card, times);
        }
        for (buffer, reply) in s.copies.drain(..) {
            let (done, mapped) = channel();
            buffer.map_async(MapMode::Read, .., move |r| {
                if r.is_ok() {
                    let _ = done.send(());
                }
            });
            let _ = reply.send(Coming { buffer, submission: submission.clone(), mapped });
        }
        if let Some(done) = s.done.take() {
            done();
        }
        // From here on it only waits for the card.
        let ended = Instant::now();
        xe_probe::record(Track::Submitting, "Submits", began, ended);
        self.card.timings.submitting_nanos.fetch_add((ended - began).as_nanos() as u64, Relaxed);
        // A submission takes a little even without passes.
        self.unfinished.push_back((submission, s.passes + 1));
        let mut left: usize = self.unfinished.iter().map(|u| u.1).sum();
        while left > PASSES / 2
            && let Some((submission, passes)) = self.unfinished.pop_front()
        {
            let _span = xe_probe::span(Track::Submitting, "Waits for the card");
            let _ = self.card.device.poll(PollType::Wait { submission_index: Some(submission), timeout: None });
            left -= passes;
        }
    }
}

fn bytes(words: &[u32]) -> &[u8] {
    // SAFETY: any bytes are valid, and u8 has no alignment.
    unsafe { std::slice::from_raw_parts(words.as_ptr().cast(), words.len() * 4) }
}

pub fn texture_view(v: &TextureView) -> BindingResource<'_> {
    BindingResource::TextureView(v)
}

pub fn storage_entry(binding: u32, visibility: ShaderStages, read_only: bool) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility,
        ty: BindingType::Buffer { ty: BufferBindingType::Storage { read_only }, has_dynamic_offset: false, min_binding_size: None },
        count: None,
    }
}

pub fn group(d: &Device, layout: &BindGroupLayout, resources: &[BindingResource]) -> BindGroup {
    let entries: Vec<_> = resources.iter().enumerate().map(|(n, r)| BindGroupEntry { binding: n as u32, resource: r.clone() }).collect();
    d.create_bind_group(&BindGroupDescriptor { label: None, layout, entries: &entries })
}

pub fn module(d: &Device, text: &str) -> ShaderModule {
    d.create_shader_module(ShaderModuleDescriptor { label: None, source: ShaderSource::Wgsl(text.into()) })
}

pub fn compute(d: &Device, layout: &BindGroupLayout, text: &str, name: &str) -> ComputePipeline {
    compute_with(d, layout, &module(d, text), name)
}

pub fn compute_with(d: &Device, layout: &BindGroupLayout, module: &ShaderModule, name: &str) -> ComputePipeline {
    let layout =
        d.create_pipeline_layout(&PipelineLayoutDescriptor { label: None, bind_group_layouts: &[Some(layout)], immediate_size: 0 });
    d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some(name),
        layout: Some(&layout),
        module,
        entry_point: Some(name),
        compilation_options: Default::default(),
        cache: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The console stops, or its memory is replaced, while the window goes on
    /// using the card.
    #[test]
    fn counts_can_be_given_up() {
        let Ok(card) = Card::open() else {
            eprintln!("skipped: no graphics card");
            return;
        };
        let mut back = Back::new(card);
        let (reply, count) = channel();
        back.core.start_counting();
        back.core.report(reply);
        back.core.submit();
        drop(count.recv().unwrap());
    }

    #[test]
    fn the_card_tells_how_long_it_worked() {
        let Ok(card) = Card::open() else {
            eprintln!("skipped: no graphics card");
            return;
        };
        if !card.device.features().contains(Clock::NEEDED) {
            eprintln!("skipped: the card cannot tell the time");
            return;
        }
        let timings = card.timings.clone();
        let mut back = Back::new(card);
        let mem = back.core.mem.clone();
        let mut clear = || {
            back.core.main().clear_buffer(&mem, 0, None);
            back.core.wait();
            timings.card_nanos.load(Relaxed)
        };
        assert_eq!(clear(), 0);
        timings.measure.store(true, Relaxed);
        let first = clear();
        assert!(first > 0 && clear() > first);
    }
}
