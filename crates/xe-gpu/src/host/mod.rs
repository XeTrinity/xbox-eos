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
//!
//! [`Host`] turns a draw into what the card has to do, copies the memory it
//! reads, and passes both on to a thread of its own (`back.rs`). So the
//! guest may change memory and registers as soon as a call returns, and
//! results do not depend on how far that thread is.

mod back;
mod clock;
mod device;
mod history;
mod pages;
mod pipeline;
mod target;
mod texture;

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, channel, sync_channel};
use std::thread::JoinHandle;
use std::time::Instant;

use rustc_hash::FxHashMap;
use wgpu::*;

pub use device::{BACKENDS, Card, Timings, descriptor, rank, suits};
pub use pages::{Claims, Held, Pages, Slots};

use crate::draw::{self, Indices, Offset, Resolve, Window, bits, reg, sbits};
use crate::edram::Edram;
use crate::fetch::Texture;
use crate::format::{Endian, target as rt};
use crate::scanout::Front;
use crate::shader::wgsl::Code;
use crate::shader::{Env, Kind, Shader};
use crate::stream::Stream;
use back::{Back, Batch, Coming, Slot, What, Work};
use history::{History, Line};
use pipeline::{Builders, Pixels, Queue, Shape};

pub const MEMORY: u64 = 512 << 20;
/// Bytes of a report of samples counted.
const REPORT: usize = 32;
/// Batches that may wait for the drawing thread.
const WAITING: usize = 16;
/// How often a page is copied back in vain before that stops. Games may write
/// one several times a frame, and take turns between a few.
const PATIENCE: u8 = 16;
/// How many copies may lie around: several frames of them.
const COPIES: usize = 256;

struct Program {
    shader: Arc<Shader>,
    /// The texture constants it uses.
    textures: Vec<u8>,
    /// By which of its textures are volumes.
    code: Vec<(u32, Arc<Code>)>,
}

impl Program {
    fn code(&mut self, volumes: u32) -> Arc<Code> {
        if let Some(c) = self.code.iter().find(|c| c.0 == volumes) {
            return c.1.clone();
        }
        let code = Arc::new(self.shader.wgsl(volumes));
        self.code.push((volumes, code.clone()));
        code
    }

    /// The texture constants it uses, and which are volumes, as bits.
    fn uses(&self, regs: &[u32]) -> (u32, u32) {
        self.textures.iter().fold((0, 0), |(used, volumes), &t| {
            let volume = bits(regs[reg::FETCH + 6 * t as usize + 5], 9, 2) == 2;
            (used | 1 << t, volumes | (volume as u32) << t)
        })
    }
}

#[derive(Default)]
struct Programs {
    all: Vec<Program>,
    /// Vertex and pixel shaders by their words.
    known: [FxHashMap<Vec<u32>, usize>; 2],
}

impl Programs {
    fn get(&self, kind: Kind, words: &[u32]) -> Option<usize> {
        self.known[(kind == Kind::Pixel) as usize].get(words).copied()
    }

    fn add(&mut self, kind: Kind, words: &[u32]) -> usize {
        let shader = Arc::new(Shader::new(kind, words));
        self.all.push(Program { textures: shader.textures().map(|t| t as u8).collect(), shader, code: Vec::new() });
        self.known[(kind == Kind::Pixel) as usize].insert(words.to_vec(), self.all.len() - 1);
        self.all.len() - 1
    }
}

impl std::ops::Index<usize> for Programs {
    type Output = Program;
    fn index(&self, n: usize) -> &Program {
        &self.all[n]
    }
}

impl std::ops::IndexMut<usize> for Programs {
    fn index_mut(&mut self, n: usize) -> &mut Program {
        &mut self.all[n]
    }
}

/// What earlier runs have used.
struct Earlier {
    programs: Programs,
    pipelines: FxHashMap<pipeline::Key, Receiver<pipeline::Pipeline>>,
    history: History,
}

impl Earlier {
    /// Start on its pipelines. None if there is no telling. `stores` is
    /// whether pixels can write to memory on this card.
    fn open(dir: &Path, builders: &Queue, stores: bool) -> Option<Earlier> {
        let (mut history, lines) = History::open(dir).ok()??;
        let (mut programs, mut pipelines) = (Programs::default(), FxHashMap::default());
        let mut numbers = Vec::new();
        for line in lines {
            let (kind, words) = match line {
                Line::Vertex(w) => (Kind::Vertex, w),
                Line::Pixel(w) => (Kind::Pixel, w),
                Line::Pipeline(mut key) => {
                    let Some(&vertex) = numbers.get(key.vertex as usize) else { continue };
                    let mut part = |n: usize, volumes| {
                        let p: &mut Program = &mut programs[n];
                        (p.code(volumes), p.shader.exports)
                    };
                    let vs = part(vertex, key.volumes[0]);
                    key.vertex = vertex as u32;
                    let mut ps = Default::default();
                    if let Some(p) = &mut key.pixels {
                        let Some(&pixel) = numbers.get(p.id as usize) else { continue };
                        p.id = pixel as u32;
                        ps = part(pixel, key.volumes[1]);
                        // The history may be of another card.
                        if ps.0.stores && !stores {
                            continue;
                        }
                    }
                    pipelines.entry(key).or_insert_with(|| builders.start(key, vs, ps));
                    continue;
                }
            };
            let n = programs.get(kind, &words).unwrap_or_else(|| programs.add(kind, &words));
            history.number(n);
            numbers.push(n);
        }
        Some(Earlier { programs, pipelines, history })
    }
}

/// What the shaders of a draw read, by ranges of the batch.
struct Inputs {
    vertices: Range<usize>,
    slots: Range<usize>,
    textures: [Option<Texture>; 32],
}

/// Where a texture is in memory.
struct Source {
    ranges: Vec<(usize, usize)>,
    /// The page clock when the card last had all of it.
    checked: u32,
}

pub struct Host {
    card: Card,
    pages: Pages,
    sources: FxHashMap<[u32; 6], Source>,
    programs: Programs,
    pipelines: FxHashMap<pipeline::Key, usize>,
    builders: Builders,
    /// Pipelines an earlier run has used and this one not yet.
    ahead: FxHashMap<pipeline::Key, Receiver<pipeline::Pipeline>>,
    /// Where to find those, until [`Host::prepare`].
    pub cache: Option<PathBuf>,
    earlier: Option<Receiver<Option<Earlier>>>,
    history: Option<History>,
    /// Whether to go on without objects whose shaders are not built yet.
    pub hasty: bool,
    /// Whether the card counts samples.
    counting: bool,
    /// Counts on their way to places in memory, oldest first.
    reports: Vec<(usize, Receiver<Coming>)>,
    /// Pages the console has read after a resolve, and how many more copies
    /// may be in vain. It will likely read them again, and should not have to
    /// wait for whatever is being drawn then.
    wanted: FxHashMap<usize, u8>,
    /// Copies of such pages on their way, each of the last resolve there.
    copies: Vec<(Range<usize>, Receiver<Coming>)>,
    /// What draws have just written to memory. Many do in a row, to the same
    /// place, so copies of such pages wait for the last one.
    streamed: Vec<Range<usize>>,
    reclaims: bool,
    /// What was copied since [`Host::begin_beside`], and as what.
    beside: Option<(Vec<Range<usize>>, Vec<u8>)>,
    batch: Batch,
    /// The drawing thread has been told to start on everything before `batch`.
    submitted: bool,
    batches: Option<SyncSender<Batch>>,
    spare: Receiver<Batch>,
    thread: Option<JoinHandle<()>>,
    /// Things games asked for that are not implemented, each once.
    pub notes: Vec<String>,
}

/// Adds the time until it is dropped.
struct Stopwatch(Arc<Timings>, fn(&Timings) -> &AtomicU64, Instant);

impl Stopwatch {
    fn new(t: &Arc<Timings>, field: fn(&Timings) -> &AtomicU64) -> Stopwatch {
        Stopwatch(t.clone(), field, Instant::now())
    }
}

impl Drop for Stopwatch {
    fn drop(&mut self) {
        (self.1)(&self.0).fetch_add(self.2.elapsed().as_nanos() as u64, Relaxed);
    }
}

/// Why the host cannot do a draw.
pub struct Unable;

impl Host {
    pub fn new(card: Card) -> Host {
        let (batches, theirs) = sync_channel(WAITING);
        let (done, spare) = channel();
        let back = Back::new(card.clone());
        let thread = std::thread::Builder::new().name("drawing".into()).spawn(move || back.run(theirs, done)).expect("a thread to draw on");
        Host {
            builders: Builders::new(&card.device),
            card,
            pages: Pages::new(MEMORY as usize),
            sources: Default::default(),
            programs: Default::default(),
            pipelines: Default::default(),
            ahead: Default::default(),
            cache: None,
            earlier: None,
            history: None,
            hasty: false,
            counting: false,
            reports: Vec::new(),
            wanted: Default::default(),
            copies: Vec::new(),
            streamed: Vec::new(),
            reclaims: false,
            beside: None,
            batch: Batch::default(),
            submitted: true,
            batches: Some(batches),
            spare,
            thread: Some(thread),
            notes: Vec::new(),
        }
    }

    pub fn name(&self) -> &str {
        &self.card.name
    }

    pub fn card(&self) -> &Card {
        &self.card
    }

    pub fn pages(&self) -> &Pages {
        &self.pages
    }

    pub fn pages_mut(&mut self) -> &mut Pages {
        &mut self.pages
    }

    fn note(&mut self, s: String) {
        if !self.notes.contains(&s) && self.notes.len() < 200 {
            self.notes.push(s);
        }
    }

    /// Hand what there is to the drawing thread.
    fn send(&mut self) {
        let next = self.spare.try_recv().unwrap_or_default();
        let batch = std::mem::replace(&mut self.batch, next);
        self.submitted = matches!(batch.work.last(), Some(Work::Submit));
        if let Err(TrySendError::Full(batch)) = self.batches.as_ref().unwrap().try_send(batch) {
            let _blocked = Stopwatch::new(&self.card.timings, |t| &t.blocked_nanos);
            self.batches.as_ref().unwrap().send(batch).expect("the drawing thread has stopped");
        }
    }

    fn push(&mut self, w: Work) {
        self.batch.work.push(w);
        self.send_full();
    }

    fn send_full(&mut self) {
        if self.batch.work.len() >= 256 || self.batch.bytes.len() >= 4 << 20 || self.batch.words.len() >= 1 << 20 {
            self.send();
        }
    }

    /// Hand over something that has a reply, and wait for it.
    fn ask(&mut self, work: impl FnOnce(std::sync::mpsc::Sender<Vec<u8>>) -> Work) -> Vec<u8> {
        let (reply, answer) = channel();
        self.batch.work.push(work(reply));
        self.send();
        let _blocked = Stopwatch::new(&self.card.timings, |t| &t.blocked_nanos);
        answer.recv().expect("the drawing thread has stopped")
    }

    /// Start working on what has been recorded. While the console waits for
    /// something this comes every 0.1 ms, and there is only room for
    /// [`WAITING`] batches.
    pub fn submit(&mut self) {
        if self.submitted && self.batch.work.is_empty() {
            return;
        }
        self.batch.work.push(Work::Submit);
        self.send();
    }

    /// Wait until the card has done everything.
    pub fn wait(&mut self) {
        self.ask(Work::Wait);
    }

    /// Bring the card's copy of a range up to date, for the work that comes
    /// next.
    fn upload(&mut self, at: usize, len: usize, ram: &[u8]) {
        let b = &mut self.batch;
        self.pages.stale(at, len, |r| {
            let from = b.bytes.len();
            b.bytes.extend_from_slice(&ram[r.clone()]);
            if let Some((ranges, bytes)) = &mut self.beside {
                ranges.push(r.clone());
                bytes.extend_from_slice(&b.bytes[from..]);
            }
            b.work.push(Work::Write { at: r.start, data: from..b.bytes.len() });
        });
    }

    /// See [`crate::Graphics::begin_beside`].
    pub fn begin_beside(&mut self) {
        self.beside.get_or_insert_default();
    }

    /// Whoever had a pointer to a page before it was copied could write there
    /// unnoticed until now. Such a copy does not count.
    pub fn end_beside(&mut self, ram: &[u8]) {
        let Some((ranges, bytes)) = self.beside.take() else { return };
        let mut bytes = &bytes[..];
        for r in ranges {
            let copy = bytes.split_off(..r.len()).unwrap();
            for (at, copy) in r.step_by(pages::PAGE).zip(copy.chunks(pages::PAGE)) {
                if ram[at..at + copy.len()] != *copy {
                    self.pages.outdated(at);
                }
            }
        }
    }

    fn upload_texture(&mut self, constant: &[u32; 6], t: &Texture, ram: &[u8]) {
        let key = texture::identity(constant);
        if self.sources.len() > 1 << 14 {
            self.sources.clear();
        }
        let clock = self.pages.clock;
        let source = self.sources.entry(key).or_insert_with(|| Source { ranges: texture::ranges(t).collect(), checked: 0 });
        if source.checked != clock {
            source.checked = clock;
            for (at, len) in source.ranges.clone() {
                self.upload(at, len, ram);
            }
        }
    }

    fn words(&mut self, words: &[u32]) -> Range<usize> {
        let from = self.batch.words.len();
        self.batch.words.extend_from_slice(words);
        from..self.batch.words.len()
    }

    /// Get everything resolves wrote to `ram`.
    pub fn settle(&mut self, ram: &mut [u8]) {
        self.fetch(self.pages.all_pending(), ram);
    }

    /// Get what `ram` lacks of pages that it has the rest of.
    pub fn settle_parts(&mut self, ram: &mut [u8]) {
        self.fetch(self.pages.all_partly(), ram);
    }

    /// Get what resolves wrote to this range, and right beside it unless
    /// copies of the range are on their way.
    pub fn settle_range(&mut self, at: usize, len: usize, ram: &mut [u8]) {
        for page in at / pages::PAGE..(at + len).div_ceil(pages::PAGE) {
            if self.pages.pending(page * pages::PAGE, 1) {
                self.wanted.insert(page, PATIENCE);
            }
        }
        self.take_copies(at, len, ram);
        if !self.pages.pending(at, len) {
            return;
        }
        let mut ranges = self.pages.all_pending();
        ranges.retain(|r| r.start < at + len && at < r.end);
        self.fetch(ranges, ram);
    }

    /// Get what is in the way of a write to this range. Games use the memory
    /// of vertices again some frames later, each time somewhere else, so once
    /// one does, all that draws write is copied back ahead of time.
    pub fn reclaim(&mut self, at: usize, len: usize, ram: &mut [u8]) {
        self.take_copies(at, len, ram);
        if self.pages.lacking(at, len) {
            self.reclaims = true;
            self.settle(ram);
        }
    }

    fn take_copies(&mut self, at: usize, len: usize, ram: &mut [u8]) {
        self.copy_streamed();
        let (now, later) = std::mem::take(&mut self.copies).into_iter().partition(|c| c.0.start < at + len && at < c.0.end);
        self.copies = later;
        self.take(now, ram);
    }

    fn take(&mut self, copies: Vec<(Range<usize>, Receiver<Coming>)>, ram: &mut [u8]) {
        if copies.is_empty() {
            return;
        }
        self.submit();
        for (range, copy) in copies {
            let c = self.arrive(copy);
            let data = c.buffer.get_mapped_range(..).expect("reading back from the graphics card");
            self.pages.settle(range.start, &data, ram);
        }
    }

    fn arrive(&self, coming: Receiver<Coming>) -> Coming {
        let _blocked = Stopwatch::new(&self.card.timings, |t| &t.blocked_nanos);
        Coming::arrive(&self.card, coming)
    }

    fn copy_streamed(&mut self) {
        for r in std::mem::take(&mut self.streamed) {
            self.copy_wanted(r, self.reclaims);
        }
    }

    /// Start to copy back what the card has written, or the pages of it that
    /// the console is likely to want.
    fn copy_wanted(&mut self, r: Range<usize>, all: bool) {
        let wanted = &mut self.wanted;
        self.copies.retain(|(old, _)| {
            let replaced = old.start < r.end && r.start < old.end;
            for page in old.clone().step_by(pages::PAGE).map(|at| at / pages::PAGE).filter(|_| replaced) {
                match wanted.get_mut(&page) {
                    Some(1) => _ = wanted.remove(&page),
                    Some(left) => *left -= 1,
                    None => (),
                }
            }
            !replaced
        });
        if wanted.is_empty() && !all {
            return;
        }
        let mut runs: Vec<Range<usize>> = Vec::new();
        for at in r.step_by(pages::PAGE).filter(|at| all || wanted.contains_key(&(at / pages::PAGE))) {
            match runs.last_mut() {
                Some(run) if run.end == at => run.end += pages::PAGE,
                _ => runs.push(at..at + pages::PAGE),
            }
        }
        for run in runs {
            let (reply, copy) = channel();
            self.copies.push((run.clone(), copy));
            self.push(Work::Copy(run, reply));
        }
    }

    fn fetch(&mut self, ranges: Vec<Range<usize>>, ram: &mut [u8]) {
        if ranges.is_empty() {
            return;
        }
        let data = self.ask(|reply| Work::Read(What::Memory(ranges.clone()), reply));
        let mut at = 0;
        for r in &ranges {
            self.pages.settle(r.start, &data[at..at + r.len()], ram);
            at += r.len();
        }
    }

    /// Get the content of EDRAM.
    pub fn save_edram(&mut self, edram: &Edram) {
        edram.fill(&self.ask(|reply| Work::Read(What::Edram, reply)));
    }

    /// Samples that have passed the depth and stencil tests.
    pub fn passed(&mut self) -> u32 {
        let n = self.ask(|reply| Work::Read(What::Passed, reply));
        u32::from_le_bytes(n.try_into().unwrap())
    }

    pub fn count_from(&mut self, passed: u32) {
        self.push(Work::CountFrom(passed));
    }

    /// Draws only count once this has been called.
    pub fn start_counting(&mut self) {
        if !std::mem::replace(&mut self.counting, true) {
            self.push(Work::Count);
        }
    }

    /// Have a count sent to `at`; see [`crate::Graphics::report_passed`].
    pub fn report_passed(&mut self, at: usize, ram: &mut [u8]) {
        if self.pages.pending(at, REPORT) {
            self.settle(ram);
        }
        self.pages.report(at, REPORT);
        let (reply, count) = channel();
        self.reports.push((at, count));
        self.push(Work::Report(reply));
    }

    /// Get the counts that go to somewhere in the pages of this range.
    /// Waits only for the draws they are about.
    pub fn collect(&mut self, at: usize, len: usize, ram: &mut [u8]) {
        if self.reports.is_empty() || !self.pages.reported(at, len) {
            return;
        }
        let pages = at / pages::PAGE..(at + len).div_ceil(pages::PAGE);
        let (now, later) = std::mem::take(&mut self.reports).into_iter().partition(|r| pages.contains(&(r.0 / pages::PAGE)));
        self.reports = later;
        self.submit();
        for (at, count) in now {
            let c = self.arrive(count);
            let report = &mut ram[at..at + REPORT];
            report.fill(0);
            report[16..20].copy_from_slice(&c.buffer.get_mapped_range(..).expect("reading a count back from the graphics card"));
            self.pages.written(at, REPORT);
        }
    }

    /// Get all of them.
    pub fn collect_all(&mut self, ram: &mut [u8]) {
        self.collect(0, ram.len(), ram);
    }

    /// Replace the content of EDRAM.
    pub fn load_edram(&mut self, edram: &Edram) {
        self.push(Work::LoadEdram(edram.copy()));
    }

    /// Have a target hold some rows, as if something small was drawn there.
    #[cfg(test)]
    fn touch(&mut self, key: target::Key, y: (u32, u32)) {
        self.push(Work::Touch(key, y));
    }

    /// Memory is no longer what it was, all of it.
    pub fn forget_memory(&mut self) {
        self.reports.clear();
        self.copies.clear();
        self.streamed.clear();
        self.pages.reset();
    }

    fn program(&mut self, kind: Kind, words: &[u32]) -> usize {
        if let Some(n) = self.programs.get(kind, words) {
            return n;
        }
        let n = self.programs.add(kind, words);
        let shader = self.programs[n].shader.clone();
        for u in &shader.unsupported {
            self.note(format!("shader: {u}"));
        }
        n
    }

    /// Get ready for the first draw on another thread. Not to be called
    /// before the machine runs: the one it replaces may still use the cache.
    pub fn prepare(&mut self) {
        let Some(dir) = self.cache.take() else { return };
        let (builders, (done, earlier)) = (self.builders.queue(), channel());
        let stores = self.card.device.features().contains(device::STORES);
        let work = move || {
            let _ = done.send(Earlier::open(&dir, &builders, stores));
        };
        if std::thread::Builder::new().name("shader history".into()).spawn(work).is_ok() {
            self.earlier = Some(earlier);
        }
    }

    /// Carry out one draw. Memory must have no stale data the card wrote in
    /// what the draw's indices came from.
    pub fn draw(&mut self, regs: &[u32], code: &[Vec<u32>; 2], prim: u32, indices: &Indices, ram: &mut [u8]) -> Result<(), Unable> {
        let mode = regs[reg::MODECONTROL] & 7;
        let pixels_store = mode == 4 && crate::shader::stores(&code[1]);
        let writes = pixels_store || mode == 4 && regs[reg::COLOR_MASK] & 0xFFFF != 0 || regs[reg::DEPTHCONTROL] & 3 != 0;
        let stores = matches!(mode, 4 | 5) && crate::shader::stores(&code[0]);
        if !(4..=6).contains(&mode) || mode != 6 && !writes && !stores {
            return Ok(());
        }
        if pixels_store && !self.card.device.features().contains(device::STORES) {
            return Err(Unable);
        }
        self.prepare();
        if let Some(e) = self.earlier.take().and_then(|e| e.recv().ok().flatten()) {
            self.programs = e.programs;
            self.ahead = e.pipelines;
            self.history = Some(e.history);
        }
        let vertex = self.program(Kind::Vertex, &code[0]);
        if mode == 6 {
            let vs = self.programs[vertex].shader.clone();
            return self.resolve(regs, &vs, ram);
        }
        let pixel = self.program(Kind::Pixel, &code[1]);
        let exports = [vertex, pixel].map(|n| self.programs[n].shader.exports);
        // If the software renderer has to do the draw, it writes to memory too.
        let drawing = if writes { Drawing::new(regs, prim, exports[1], pixels_store)? } else { None };
        let auto: Vec<u32>;
        let list = match indices {
            Indices::Auto(n) => {
                auto = (0..*n).collect();
                &auto
            }
            Indices::List(l) => l,
        };
        let reset = (regs[reg::SC_MODE_CNTL] >> 21 & 1 != 0).then_some(regs[reg::RESET_INDX]);
        if !stores && !pixels_store {
            self.copy_streamed();
        }
        // Its vertices are what they were before it writes to memory.
        match (drawing, draw::assemble(prim, list, reset)) {
            (Some(_), None) => self.note(format!("primitive type {prim}")),
            (Some(d), Some(prims)) if !prims.is_empty() => self.pixels(regs, code, d, [vertex, pixel], &prims, ram),
            _ => (),
        }
        if stores {
            self.stream(regs, code, vertex, &draw::distinct(list, reset).0, ram);
        }
        Ok(())
    }

    /// Left, top, right, bottom of what rectangles can touch. None if it would
    /// take long to tell.
    fn reach(&mut self, regs: &[u32], window: &Window, vertex: usize, prims: &[[u32; 3]], ram: &[u8]) -> Option<[i32; 4]> {
        let code = self.programs[vertex].code(0);
        let vs = &self.programs[vertex].shader;
        if prims.len() > 4 || vs.stores || vs.textures().next().is_some() {
            return None;
        }
        let pending = |&c: &u8| {
            let (at, len) = texture::vertex_range(regs, c);
            self.pages.pending(at, len)
        };
        if code.vertex_fetches.iter().any(pending) {
            return None;
        }
        let verts = draw::shade_vertices(vs, &Env { regs, ram, textures: &[] }, prims.as_flattened(), None);
        window.reach(prims, &verts)
    }

    fn pixels(
        &mut self,
        regs: &[u32],
        code: &[Vec<u32>; 2],
        mut d: Drawing,
        [vertex, pixel]: [usize; 2],
        prims: &[[u32; 3]],
        ram: &mut [u8],
    ) {
        // Games clear part of a surface with a rectangle and leave the scissor
        // open. All rows within it would pointlessly claim EDRAM tiles.
        if d.shape == Shape::Rectangle
            && let Some(r) = self.reach(regs, &d.window, vertex, prims, ram)
        {
            let [x0, y0, x1, y1] = r.map(|v| v.max(0) as u32);
            d.clip = [d.clip[0].max(x0), d.clip[1].max(y0), d.clip[2].min(x1), d.clip[3].min(y1)];
            if d.clip[0] >= d.clip[2] || d.clip[1] >= d.clip[3] {
                return;
            }
        }
        let exports = [vertex, pixel].map(|n| self.programs[n].shader.exports);
        let colors = regs[reg::MODECONTROL] & 7 == 4;
        let (used, volumes) = self.programs[vertex].uses(regs);
        let (pixel_used, pixel_volumes) = if colors { self.programs[pixel].uses(regs) } else { (0, 0) };
        let volumes = [volumes, pixel_volumes];
        let vs = self.programs[vertex].code(volumes[0]);
        let ps = if colors { self.programs[pixel].code(volumes[1]) } else { Default::default() };
        let written = if ps.stores { self.streams(regs, 0x2308, &ps, ram) } else { Vec::new() };
        let inputs = self.inputs(regs, [&vs, &ps], volumes, used | pixel_used, ram);
        let streams = self.written(&written);

        let key = pipeline::Key {
            vertex: vertex as u32,
            pixels: colors.then(|| Pixels {
                id: pixel as u32,
                interps: (bits(regs[reg::PROGRAM_CNTL], 20, 4) + 1).min(16),
                flat: !regs[reg::INTERPOLATOR_CNTL] & 0xFFFF,
                param_gen: (regs[reg::PROGRAM_CNTL] >> 18 & 1 != 0).then_some((bits(regs[reg::CONTEXT_MISC], 8, 8) & 63) as u8),
                alpha_test: d.alpha.is_some(),
                alpha_to_mask: regs[reg::COLORCONTROL] & 16 != 0,
                half_depth: d.depth.is_some_and(|k| k.format != target::DEPTH),
                sums: d.sums,
            }),
            volumes,
            shape: d.shape,
            ..d.key
        };
        let pipeline = self.pipeline(key, code, (vs.clone(), exports[0]), (ps.clone(), exports[1]));

        // Without a clear, an effect or part of a menu the whole picture is
        // wrong, and it may be kept. None of those look at depth.
        let solid = matches!(d.shape, Shape::Polygon | Shape::Sloped) && d.key.depth.is_some_and(|k| k.compare != CompareFunction::Always);
        // Only its depth test and the count of samples are left.
        use crate::shader::export;
        let any_sample = !ps.stores
            && exports[1] >> export::DEPTH & 1 == 0
            && !self.programs[pixel].shader.kills
            && d.alpha.is_none()
            && regs[reg::COLORCONTROL] & 16 == 0
            && regs[reg::COLOR_MASK] & 0xFFFF == 0;
        let constant_result = self.programs[vertex].shader.stores
            && (!colors || any_sample)
            && exports[0] >> export::POINT_SIZE & 1 == 0
            && self.programs[vertex].shader.stays_at_origin(regs);
        let b = &mut self.batch;
        let from = b.words.len();
        b.words.extend_from_slice(prims.as_flattened());
        let indices = from..b.words.len();
        d.uniforms(regs, [&vs, &ps], &inputs.textures, &mut b.words);
        let work = back::Draw {
            pipeline,
            optional: self.hasty && solid && !ps.stores,
            constant_result,
            shape: d.shape,
            colors: d.colors,
            depth: d.depth,
            // With these a value passes, or not, as it would once rounded.
            high_depth: d.key.depth.and_then(|k| match k.compare {
                CompareFunction::LessEqual | CompareFunction::Greater => Some(true),
                CompareFunction::GreaterEqual | CompareFunction::Less => Some(false),
                _ => None,
            }),
            clip: d.clip,
            constant: d.constant,
            stencil: regs[reg::STENCIL] & 0xFF,
            uniforms: indices.end..b.words.len(),
            indices,
            vertices: inputs.vertices,
            streams,
            stores: ps.stores,
            slots: inputs.slots,
        };
        self.push(Work::Draw(Box::new(work)));
    }

    /// The streams a shader writes to, whose constants start at that of
    /// register `base`: each from its first byte to the one after its last.
    /// The card has what is there now.
    ///
    /// Where it writes is up to the shader, but games keep the streams in
    /// constants.
    fn streams(&mut self, regs: &[u32], base: usize, code: &Code, ram: &mut [u8]) -> Vec<(usize, usize)> {
        let mut written: Vec<(usize, usize)> = Vec::new();
        for &n in &code.constants {
            let at = float_constant(regs[base], n);
            let Some(stream) = Stream::new(*regs[at..].first_chunk().unwrap()) else { continue };
            let (start, len) = stream.range();
            // A swap for another endianness moves bytes within 16.
            let exact = (start & !15, (start + len).next_multiple_of(16).min(ram.len()));
            if exact.0 < exact.1 && !written.contains(&exact) {
                written.push(exact);
            }
        }
        for &(from, to) in &written {
            let (at, len) = pages_of(from, to);
            self.collect(at, len, ram);
        }
        // The console may never get to the memory that was copied back.
        if self.copies.len() > COPIES {
            // Those of what was written again since are of no use.
            self.copy_streamed();
            let old = self.copies.drain(..COPIES / 2).collect();
            self.take(old, ram);
        }
        for &(from, to) in &written {
            let (at, len) = pages_of(from, to);
            self.upload(at, len, ram);
        }
        written
    }

    /// The next draw writes there, and has all it reads. Gives the pages as
    /// spans of the batch.
    fn written(&mut self, written: &[(usize, usize)]) -> Range<usize> {
        let start = self.batch.spans.len();
        for &(from, to) in written {
            self.pages.resolved(from, to - from);
            let (at, len) = pages_of(from, to);
            if !self.batch.spans[start..].contains(&(at, len)) {
                self.batch.spans.push((at, len));
            }
            if !self.streamed.contains(&(at..at + len)) {
                self.streamed.push(at..at + len);
            }
        }
        start..self.batch.spans.len()
    }

    /// Bring over what shaders read; `used` has a bit for each texture
    /// constant, and `volumes` too, for each of the shaders.
    fn inputs(&mut self, regs: &[u32], codes: [&Code; 2], volumes: [u32; 2], used: u32, ram: &[u8]) -> Inputs {
        let spans = self.batch.spans.len();
        for &c in &codes[0].vertex_fetches {
            let (at, len) = texture::vertex_range(regs, c);
            self.upload(at, len, ram);
            self.batch.spans.push((at, len));
        }
        let mut textures: [Option<Texture>; 32] = [const { None }; 32];
        for t in (0..32).filter(|t| used >> t & 1 != 0) {
            let constant = constant(regs, t);
            if let Some(texture) = Texture::new(constant) {
                self.upload_texture(constant, &texture, ram);
                textures[t as usize] = Some(texture);
            }
        }

        let slots = self.batch.slots.len();
        for (code, volumes) in codes.into_iter().zip(volumes) {
            let of = |slot: u8| &textures[slot as usize];
            self.batch.slots.extend(code.textures.iter().map(|&n| match of(n) {
                Some(_) => Slot::Texture(*constant(regs, n as u32)),
                None => Slot::Blank(volumes >> n & 1 != 0),
            }));
            let key = |s: &crate::shader::wgsl::Sampler| of(s.slot).as_ref().map_or(texture::NO_TEXTURE, |t| texture::sampler_key(t, *s));
            self.batch.slots.extend(code.samplers.iter().map(|s| Slot::Sampler(key(s))));
        }
        Inputs { vertices: spans..self.batch.spans.len(), slots: slots..self.batch.slots.len(), textures }
    }

    /// The number of a pipeline, which it gets when it is first used. Its
    /// shaders come with their exports.
    fn pipeline(&mut self, key: pipeline::Key, code: &[Vec<u32>; 2], vs: (Arc<Code>, u64), ps: (Arc<Code>, u64)) -> usize {
        let next = self.pipelines.len();
        let pipeline = *self.pipelines.entry(key).or_insert(next);
        if pipeline == next {
            let coming = match self.ahead.remove(&key) {
                Some(p) => p,
                None => {
                    if let Some(h) = &mut self.history {
                        // Without it the next run is slower, no more.
                        let _ = h.add(key, [&code[0], &code[1]]);
                    }
                    self.builders.start(key, vs, ps)
                }
            };
            self.builders.hurry(&key);
            self.batch.work.push(Work::Pipeline(coming));
        }
        pipeline
    }

    fn stream(&mut self, regs: &[u32], code: &[Vec<u32>; 2], vertex: usize, numbers: &[u32], ram: &mut [u8]) {
        if numbers.is_empty() {
            return;
        }
        let (used, volumes) = self.programs[vertex].uses(regs);
        let vs = self.programs[vertex].code(volumes);

        let mut written = self.streams(regs, 0x2307, &vs, ram);
        let inputs = self.inputs(regs, [&vs, &Code::default()], [volumes, 0], used, ram);
        let streams = self.written(&written);

        let key = pipeline::Key {
            vertex: vertex as u32,
            pixels: None,
            volumes: [volumes, 0],
            shape: Shape::Stream,
            cull: None,
            cw_front: false,
            samples: 1,
            targets: [None; 4],
            depth: None,
        };
        let pipeline = self.pipeline(key, code, (vs.clone(), 0), Default::default());
        let indices = self.words(numbers);
        let b = &mut self.batch;
        let mut head = [0; 48];
        head[16] = numbers.len() as u32;
        head[18] = regs[reg::INDX_OFFSET];
        b.words.extend(head);
        shader_uniforms(regs, [&vs, &Code::default()], &inputs.textures, &mut b.words);
        let work = back::Draw {
            pipeline,
            optional: false,
            constant_result: false,
            shape: Shape::Stream,
            colors: [None; 4],
            depth: None,
            high_depth: None,
            clip: [0; 4],
            constant: Color::TRANSPARENT,
            stencil: 0,
            uniforms: indices.end..b.words.len(),
            indices,
            vertices: inputs.vertices,
            streams,
            stores: false,
            slots: inputs.slots,
        };
        // Many such draws in a row each write to memory and then draw or count
        // samples. Going back and forth between the two is slow for the card,
        // so this goes before draws that do not notice, with what it needs.
        let mut work = vec![Work::Draw(Box::new(work))];
        while let Some(w) = self.batch.work.pop_if(|w| matches!(w, Work::Write { .. } | Work::Pipeline(_))) {
            if let Work::Write { at, data } = &w {
                written.push((*at, at + data.len()));
            }
            work.push(w);
        }
        let stays = |w: &Work| match w {
            Work::Draw(d) => d.shape == Shape::Stream || d.stores || !d.constant_result && self.reads(d, &written),
            _ => true,
        };
        let before = self.batch.work.iter().rposition(stays).map_or(0, |n| n + 1);
        self.batch.work.splice(before..before, work.into_iter().rev());
        self.send_full();
    }

    /// Whether a draw of this batch reads any of these stretches of memory,
    /// each from its first byte to the one after its last.
    fn reads(&self, d: &back::Draw, stretches: &[(usize, usize)]) -> bool {
        let hit = |&(at, len): &(usize, usize)| stretches.iter().any(|&(from, to)| from < at + len && at < to);
        let texture = |s: &Slot| match s {
            Slot::Texture(c) => self.sources.get(&texture::identity(c)).is_none_or(|s| s.ranges.iter().any(hit)),
            _ => false,
        };
        self.batch.spans[d.vertices.clone()].iter().any(hit) || self.batch.slots[d.slots.clone()].iter().any(texture)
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
            self.pages.pending(at, len)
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
        let unknown = r.command < 2 && color.is_some() && crate::format::encode(r.format, [0.0; 4]).is_none();
        if unknown {
            self.note(format!("resolve to texture format {}", r.format));
        }
        // One that stores nothing needs nothing read either: only the
        // software renderer keeps the hash.
        if r.command < 2 && !unknown {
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
            let row = d.pitch.next_multiple_of(32) as usize;
            let (from, len) = if d.volume {
                (0, row * d.height.next_multiple_of(32) as usize * 4 * (d.slice as usize / 4 + 1))
            } else {
                let top = (y0 & !31) as usize * row;
                (top, y1.next_multiple_of(32) as usize * row - top)
            };
            let at = (d.base & 0x1FFF_FFFF) as usize;
            let (at, end) = (at + (from << log2) & !(pages::PAGE - 1), (at + (from + len << log2)).next_multiple_of(pages::PAGE));
            self.collect(at, end - at, ram);
            self.upload(at, end - at, ram);
            let mut w = target::surface_words(&key).to_vec();
            if color.is_none() {
                w[4] = 0;
            }
            w.extend([x0, y0, x1, y1]);
            w.extend([d.base, d.pitch, d.height, d.volume as u32, d.slice, endian(d.endian), format, r.swap as u32]);
            w.extend([r.picks.start, r.picks.len() as u32, r.scale.to_bits(), r.float as u32, r.number, 0, 0, 0]);
            self.pages.resolved(at, end - at);
            let words = self.words(&w);
            let groups = ((x1 - (x0 & !7)).div_ceil(8), (y1 - (y0 & !7)).div_ceil(8));
            self.push(Work::Resolve { from: key, rows: (y0, y1), to: at..end, words, groups });
            self.copy_wanted(at..end, false);
        }
        let mut fill = |key: target::Key, value: [u32; 2]| {
            let mut w = target::surface_words(&key).to_vec();
            let (sx, sy) = key.msaa;
            w.extend([x0 << sx, y0 << sy, x1 << sx, y1 << sy, value[0], value[1], 0, 0]);
            let words = self.words(&w);
            let groups = ((x1 - x0 << sx).div_ceil(8), (y1 - y0 << sy).div_ceil(8));
            let across = x0 == 0 && x1 + (80 >> sx) > key.size().0;
            self.push(Work::Fill { key, rows: (y0, y1), across, words, groups });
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
    /// size. Another thread calls `done` once commands that use the
    /// picture may be submitted.
    pub fn show(&mut self, front: &Front, ram: &[u8], picture: &TextureView, done: impl FnOnce() + Send + 'static) {
        let size = front.pitch.next_multiple_of(32) as usize * front.height.next_multiple_of(32) as usize * 4;
        let at = (front.base & 0x1FFF_FFFF) as usize;
        self.upload(at, size, ram);
        let words = self.words(&[front.base, front.pitch, front.width, front.height, front.deep as u32]);
        let groups = (front.width.div_ceil(8), front.height.div_ceil(8));
        self.push(Work::Show { from: (at, size), words, groups, picture: picture.clone(), done: Box::new(done) });
        self.send();
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.batches = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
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
    /// Added to depth.
    offset: Offset,
    sums: [u8; 4],
    /// The parts of the pipeline key that do not depend on shaders.
    key: pipeline::Key,
}

impl Drawing {
    /// None when it cannot change anything. With `stores` its pixels write to
    /// memory.
    fn new(regs: &[u32], prim: u32, exports: u64, stores: bool) -> Result<Option<Drawing>, Unable> {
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
        if width == 0 {
            return Ok(None);
        }
        let samples = 1 << (msaa.0 + msaa.1);
        let window = Window::new(regs);
        let pixels = regs[reg::MODECONTROL] & 7 == 4;

        let mut colors = [None; 4];
        let mut targets = [None; 4];
        let mut sums = [0; 4];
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
            let blend = blend(regs[reg::BLENDCONTROL[n]], &mut blends);
            // The host takes a surface only once. The last colour stays.
            if let Some(twice) = colors.iter().position(|c| *c == Some(key)) {
                let adds = |n: usize| regs[reg::BLENDCONTROL[n]] & 0x1FFF_1FFF == 0x0101_0101;
                let other = regs[reg::COLOR_MASK] >> (4 * twice) & 15;
                if adds(n) && adds(twice) && mask == other {
                    sums[n] = sums[twice] | 1 << twice;
                } else if mask & has != has || blend.is_some() {
                    return Err(Unable);
                }
                (colors[twice], targets[twice], sums[twice]) = (None, None, 0);
            }
            colors[n] = Some(key);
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
        let mut offset = Offset::default();
        if let Some(key) = depth {
            let [front, back, other] = Offset::new(regs);
            offset = match mode & 3 {
                _ if !polygon => other,
                1 => back,
                2 => front,
                _ if control & 2 != 0 && front != back => return Err(Unable),
                _ => front,
            };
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
        if stores && depth.is_none() && colors == [None; 4] {
            // The host has no pixels without a target.
            let key = target::Key::new(regs[reg::COLOR_INFO[0]] & 0xFFF, width, msaa, 0);
            colors[0] = Some(key);
            targets[0] = Some((key.host(), None, ColorWrites::empty()));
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
        let shape = if polygon && offset.slope != 0.0 { Shape::Sloped } else { shape };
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
            offset,
            sums,
            key,
        }))
    }

    /// Add the words of `Uniforms`, all but [`back::FIRST`].
    fn uniforms(&self, regs: &[u32], codes: [&Code; 2], textures: &[Option<Texture>; 32], out: &mut Vec<u32>) {
        let w = &self.window;
        let f = |v: f32| v.to_bits();
        let half_depth = self.depth.is_some_and(|k| k.format != target::DEPTH);
        out.extend(w.scale.map(f));
        out.push(f(if half_depth { 0.5 } else { 1.0 }));
        // The host has pixel centres on halves.
        let shift = [w.shift.0, w.shift.1].map(|s| s as f32 - w.half + 0.5);
        out.extend([f(w.offset[0] + shift[0]), f(w.offset[1] + shift[1]), f(w.offset[2] + self.offset.constant), f(self.offset.slope)]);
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
        out.extend([mode, 0, regs[reg::INDX_OFFSET], self.alpha.unwrap_or(7)]);
        out.extend([regs[reg::ALPHA_REF], 0, 0, 0]);
        out.extend(&regs[reg::USER_CLIP..reg::USER_CLIP + 24]);
        shader_uniforms(regs, codes, textures, out);
    }
}

/// The part of `Uniforms` that translated shaders read.
fn shader_uniforms(regs: &[u32], codes: [&Code; 2], textures: &[Option<Texture>; 32], out: &mut Vec<u32>) {
    out.extend(&regs[0x4900..0x4908]);
    out.extend(&regs[0x4908..0x4928]);
    for &c in &codes[0].vertex_fetches {
        let k = reg::FETCH + 2 * c as usize;
        out.extend([bits(regs[k], 2, 27), regs[k + 1] & 3, 0, 0]);
    }
    let blank = |n: usize, words: usize| if n == 0 { words } else { 0 };
    out.resize(out.len() + blank(codes[0].vertex_fetches.len(), 4), 0);
    for code in codes {
        for &n in &code.textures {
            out.extend(textures[n as usize].as_ref().map_or([0; 12], texture::words));
        }
        out.resize(out.len() + blank(code.textures.len(), 12), 0);
    }
    for (code, base) in [(codes[0], regs[0x2307]), (codes[1], regs[0x2308])] {
        for &n in &code.constants {
            let at = float_constant(base, n);
            out.extend(&regs[at..at + 4]);
        }
        out.resize(out.len() + blank(code.constants.len(), 4), 0);
    }
}

/// Where the pages of a stretch of memory start, and their length.
fn pages_of(from: usize, to: usize) -> (usize, usize) {
    let start = from & !(pages::PAGE - 1);
    (start, to.next_multiple_of(pages::PAGE) - start)
}

/// The register of float constant `n` of a shader whose first one `base` says.
fn float_constant(base: u32, n: u16) -> usize {
    0x4000 + 4 * (((base & 0x1FF) + n as u32) & 0x1FF) as usize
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

fn constant(regs: &[u32], slot: u32) -> &[u32; 6] {
    regs[reg::FETCH + 6 * slot as usize..].first_chunk().unwrap()
}
