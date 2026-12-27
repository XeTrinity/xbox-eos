//! Recompiles PowerPC code to host code, a few hundred instructions at a
//! time, with Cranelift.
//!
//! Compiled code does exactly what the interpreter would: the same
//! registers, memory, order of device accesses and instruction count, so a
//! run may switch between the two at any instruction.
//!
//! Host code depends on where things are only through [`Symbol`]s, so it can
//! be kept in a file for the next run. In memory it is never freed on its
//! own: when the guest has rewritten code its blocks are forgotten, and when
//! the arena is full it starts over.
//!
//! Compiling happens on other threads. When its results arrive depends on
//! the host, and changes nothing but speed.

mod cache;
mod region;
mod translate;
mod vmx;

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::hash::{BuildHasherDefault, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use cache::{Cache, Hash, Piece};
use cranelift_codegen::binemit::Reloc;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{ExternalName, MaybeRelSourceLoc, SourceLoc};
use cranelift_codegen::isa::OwnedTargetIsa;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_codegen::{MachReloc, RelocTarget};
use cranelift_frontend::FunctionBuilderContext;
use sha1::{Digest, Sha1};
use xe_cpu::state::{Chain, chain_slot};
use xe_cpu::{Bus, Halt, Thread, msr};

pub use region::PAGE;
use region::{Block, Region};
use translate::{BAIL, Input, PREFETCH, SYMBOLS, Symbol};

/// The machine state compiled code depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Mode(u8);

impl Mode {
    pub fn of(t: &Thread) -> Self {
        let m = t.msr;
        let bit = |b: u64, n: u8| ((m & b != 0) as u8) << n;
        // Vector code is compiled for non-Java mode only.
        let vmx = (m & msr::VMX != 0 && t.vscr & 0x1_0000 != 0) as u8;
        // Floating-point code only for round-to-nearest.
        let fp = (m & msr::FP != 0 && t.fpscr & 3 == 0) as u8;
        Mode(bit(msr::DR, 0) | bit(msr::HV, 1) | bit(msr::SF, 2) | bit(msr::PR, 3) | bit(msr::IR, 4) | fp << 5 | vmx << 6)
    }
    fn sf(self) -> bool {
        self.0 & 4 != 0
    }
    fn hv(self) -> bool {
        self.0 & 2 != 0
    }
    fn pr(self) -> bool {
        self.0 & 8 != 0
    }
    fn vmx(self) -> bool {
        self.0 & 64 != 0
    }
    fn fp(self) -> bool {
        self.0 & 32 != 0
    }
    fn real_mode_fetch(self) -> bool {
        self.0 & 16 == 0
    }
    /// See [`Thread::fast_mode`].
    fn fast_mode(self) -> u64 {
        ((self.0 & 7) as u64) << 1 | 1
    }
}

/// What a piece of code was compiled for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    pub ea: u64,
    /// Where the code is ([`Bus::code_addr`]).
    pub at: u32,
    pub mode: Mode,
}

impl Key {
    fn word(&self) -> usize {
        (self.ea & 0xFFF) as usize / 4
    }

    /// The key of the page's first word.
    fn page(&self) -> Key {
        Key { ea: self.ea & !0xFFF, at: self.at & !0xFFF, mode: self.mode }
    }

    /// The key of word `i` of the page this is the key of.
    fn with_word(&self, i: usize) -> Key {
        Key { ea: self.ea + 4 * i as u64, at: self.at + 4 * i as u32, mode: self.mode }
    }
}

/// What helpers called from compiled code work on.
#[repr(C)]
struct Ctx<'a> {
    /// Result of a slow load, or 16 bytes to store, in memory order.
    value: [u64; 2],
    /// Instructions that may run before control goes back to [`Jit::run`].
    left: i32,
    /// Those taken away by [`Ctx::stop`].
    unused: i32,
    thread: *mut Thread,
    bus: *mut (dyn Bus + 'a),
    mode: Mode,
    halt: Option<Halt>,
}

impl Ctx<'_> {
    /// Have the region leave soon.
    fn stop(&mut self) {
        self.unused += std::mem::take(&mut self.left);
    }
}

/// Host code of a region; called through [`Enter`] only.
type Code = u64;
type Enter = unsafe extern "C" fn(Code, *mut Thread, *mut Ctx) -> u64;

/// How a run of compiled code ended.
#[derive(Debug)]
pub struct Ran {
    pub insns: u64,
    /// The interpreter has to do the next instruction.
    pub bail: bool,
    pub halt: Option<Halt>,
}

/// Runs of a piece of code before it is compiled.
const HOT: u8 = 30;
const HEAT: usize = 1 << 20;
const ARENA: usize = 512 << 20;
/// Pieces a thread loads at a time.
const LOADS: usize = 8;
/// Jobs for the next run to keep. Each may hold a page.
const SPARES: usize = 4096;
/// How long to wait for the cache rather than interpret.
const PATIENCE: Duration = Duration::from_micros(300);
/// Times an instruction is compiled as part of code that starts elsewhere.
/// Less makes loops come apart, more fills the host's caches with copies.
const COPIES: u8 = 4;
/// In [`Home::copies`]: a block starts here.
const START: u8 = 0x80;

pub enum Found {
    Code(Compiled),
    /// Not compiled; `hot` says it is time to ask for it.
    None {
        hot: bool,
    },
}

#[derive(Clone, Copy)]
pub struct Compiled(Code);

struct Entry {
    code: Code,
    lines: u32,
}

/// Code on its way through a compiler thread.
struct Pending {
    id: u64,
    lines: u32,
}

/// What is compiled of a page of the program.
struct Home {
    /// The code for each word, or [`Jit::miss`]. Compiled code jumps through
    /// these within the page.
    links: Box<[AtomicU64; PAGE]>,
    copies: Box<[u8; PAGE]>,
    /// Whether everything the cache has for the page has been asked for.
    loaded: bool,
}

impl Home {
    fn add(&mut self, blocks: &[Block]) {
        for b in blocks {
            self.copies[b.start..b.start + b.len].iter_mut().for_each(|n| *n += (*n & !START < COPIES) as u8);
            self.copies[b.start] |= START;
        }
    }
}

/// Work for the compiler threads. What the cache should have goes first, and
/// the emulator's own thread helps where that takes no reading.
#[derive(Default)]
struct Queue {
    waiting: Mutex<Waiting>,
    more: Condvar,
    /// Threads that may work on spares at once.
    sparing: usize,
    spared: AtomicU64,
}

#[derive(Default)]
struct Waiting {
    loads: VecDeque<Job>,
    reads: VecDeque<Job>,
    compiles: VecDeque<Job>,
    /// To compile for other modes, for the next run.
    spares: VecDeque<Job>,
    /// Threads at work on those.
    sparing: usize,
    closed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// The cache should have it, in memory.
    Load,
    /// The cache should have it.
    Read,
    Compile,
    Spare,
}

impl Queue {
    fn push(&self, job: Job) {
        let mut w = self.waiting.lock().unwrap();
        // One is loaded sooner than another thread wakes up, and spares are
        // for threads that are up already.
        let wake = match job.kind {
            Kind::Load => !w.loads.is_empty(),
            Kind::Read | Kind::Compile => true,
            Kind::Spare => false,
        };
        match job.kind {
            Kind::Load => w.loads.push_back(job),
            Kind::Read => w.reads.push_back(job),
            Kind::Compile => w.compiles.push_back(job),
            // What does not fit gets another chance in the next run.
            Kind::Spare if w.spares.len() == SPARES => return,
            Kind::Spare => w.spares.push_back(job),
        }
        drop(w);
        if wake {
            self.more.notify_one();
        }
    }

    fn load(&self) -> Option<Job> {
        self.waiting.lock().unwrap().loads.pop_front()
    }

    /// Waits for something to do. None if there will not be anything.
    fn next(&self) -> Option<Job> {
        let mut w = self.waiting.lock().unwrap();
        loop {
            if w.closed {
                return None;
            }
            if let Some(job) = w.loads.pop_front().or_else(|| w.reads.pop_front()).or_else(|| w.compiles.pop_front()) {
                return Some(job);
            }
            if w.sparing < self.sparing
                && let Some(job) = w.spares.pop_front()
            {
                w.sparing += 1;
                return Some(job);
            }
            w = self.more.wait(w).unwrap();
        }
    }

    fn spared(&self) {
        self.waiting.lock().unwrap().sparing -= 1;
        self.spared.fetch_add(1, Relaxed);
    }

    fn close(&self) {
        self.waiting.lock().unwrap().closed = true;
        self.more.notify_all();
    }
}

/// Code to compile or load, all from one page.
struct Job {
    kind: Kind,
    words: Arc<[u32; PAGE]>,
    /// Address of [`Home::links`].
    links: usize,
    parts: Vec<Part>,
}

struct Part {
    id: u64,
    key: Key,
    blocks: Vec<Block>,
}

struct Done {
    id: u64,
    key: Key,
    code: Vec<u8>,
    known: bool,
    kept: bool,
    insns: u64,
    nanos: u64,
}

/// Finding and running code only takes a shared reference, so guest threads
/// can do it on several host threads at once.
pub struct Jit {
    arena: region_alloc::Allocation,
    used: usize,
    enter: Enter,
    /// Goes back to [`Jit::run`] to look for code.
    miss: Code,
    /// How much of the arena these two take.
    fixed: usize,
    /// Changes when code has been forgotten.
    epoch: u64,
    blocks: HashMap<Key, Entry, BuildHasherDefault<KeyHasher>>,
    /// By the key of the page's first word.
    homes: HashMap<Key, Home, BuildHasherDefault<KeyHasher>>,
    /// Keys of the blocks in each page of code.
    pages: HashMap<u32, Vec<Key>, BuildHasherDefault<KeyHasher>>,
    /// How often code that is not compiled was wanted, by a hash of its key.
    heat: Arc<[AtomicU8]>,
    kept: Arc<Kept>,
    pending: HashMap<Key, Pending, BuildHasherDefault<KeyHasher>>,
    last_id: u64,
    /// Pieces on their way that the cache should have.
    loading: usize,
    /// When the last of them was asked for.
    asked: Instant,
    queue: Arc<Queue>,
    loader: Loader,
    done: Mutex<mpsc::Receiver<Vec<Done>>>,
    compilers: Vec<JoinHandle<()>>,
    pub stats: Stats,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub compiled: u64,
    /// Of these, how many were there from an earlier run.
    pub kept: u64,
    pub insns: u64,
    pub host_bytes: u64,
    pub dropped: u64,
    /// Time spent on all compiler threads together.
    pub nanos: u64,
}

// SAFETY: the arena and the function pointers into it belong to the Jit, and
// the arena changes only through a unique reference.
unsafe impl Send for Jit {}
unsafe impl Sync for Jit {}

impl Jit {
    /// With `threads` threads that compile. What they make is kept in the
    /// folder `cache` for the next time.
    pub fn new(threads: usize, cache: Option<&Path>) -> Result<Self, String> {
        let mut flags = settings::builder();
        for (k, v) in [
            // Optimizing takes longer to compile and the result is no faster.
            ("opt_level", "none"),
            ("enable_probestack", "false"),
            // Tail calls need them.
            ("preserve_frame_pointers", "true"),
            ("enable_verifier", if cfg!(debug_assertions) { "true" } else { "false" }),
        ] {
            flags.set(k, v).map_err(|e| e.to_string())?;
        }
        let isa = cranelift_native::builder()?.finish(settings::Flags::new(flags)).map_err(|e| e.to_string())?;
        let mut arena = region_alloc::alloc(ARENA, region_alloc::Protection::READ_WRITE_EXECUTE).map_err(|e| e.to_string())?;
        let kept = Arc::new(Kept { dir: cache.map(Path::to_path_buf), cache: OnceLock::new() });
        let mut c = Compiler::new(isa.clone(), kept.clone());
        translate::enter(&mut c.cctx.func, &mut c.fctx, isa.default_call_conv(), isa.frontend_config());
        let mut fixed = 0;
        // SAFETY: the arena is larger.
        let mut place = |code: Vec<u8>| unsafe {
            let p = arena.as_mut_ptr::<u8>().add(fixed);
            std::ptr::copy_nonoverlapping(code.as_ptr(), p, code.len());
            fixed += code.len().next_multiple_of(64);
            p
        };
        // SAFETY: this is a function of this type.
        let enter = unsafe { std::mem::transmute::<*mut u8, Enter>(place(c.finish().code)) };
        translate::miss(&mut c.cctx.func, &mut c.fctx, isa.frontend_config());
        let miss = place(c.finish().code) as Code;
        let queue = Arc::new(Queue { sparing: threads.div_ceil(6), ..Default::default() });
        let loader = Loader { kept: kept.clone(), reader: None };
        let (finished, done) = mpsc::channel();
        let heat: Arc<[AtomicU8]> = (0..HEAT).map(|_| AtomicU8::new(0)).collect();
        let mut compilers = Vec::new();
        for n in 0..threads {
            let (queue, finished, mut c) = (queue.clone(), finished.clone(), Compiler::new(isa.clone(), kept.clone()));
            let first = (n == 0).then(|| heat.clone());
            let work = move || {
                if let Some(heat) = first {
                    c.loader.kept.open(&c.isa);
                    c.loader.kept.warm(&heat);
                    if let Some(Some(cache)) = c.loader.kept.cache.get() {
                        cache.read_ahead();
                    }
                }
                while let Some(job) = queue.next() {
                    if job.kind == Kind::Spare {
                        job.parts.iter().for_each(|p| c.spare(&job.words, p));
                        queue.spared();
                        continue;
                    }
                    if finished.send(job.parts.iter().map(|p| c.compile(&job, p)).collect()).is_err() {
                        return;
                    }
                    queue.push(Job { kind: Kind::Spare, ..job });
                }
            };
            compilers.push(std::thread::Builder::new().name("recompiler".into()).spawn(work).map_err(|e| e.to_string())?);
        }
        Ok(Jit {
            arena,
            used: fixed,
            enter,
            miss,
            fixed,
            epoch: 0,
            blocks: HashMap::default(),
            homes: HashMap::default(),
            pages: HashMap::default(),
            heat,
            kept,
            pending: HashMap::default(),
            last_id: 0,
            loading: 0,
            asked: Instant::now(),
            queue,
            loader,
            done: Mutex::new(done),
            compilers,
            stats: Stats::default(),
        })
    }

    /// Forget everything.
    pub fn clear(&mut self) {
        self.used = self.fixed;
        self.epoch += 1;
        self.blocks.clear();
        self.homes.clear();
        self.pages.clear();
        self.heat.iter().for_each(|h| h.store(0, Relaxed));
        self.kept.warm(&self.heat);
        self.pending.clear();
    }

    /// Forget the blocks that hold code from the 128-byte line at `at`.
    pub fn invalidate(&mut self, at: u32) {
        let page = at >> 12;
        let line = 1u32 << ((at & 0xFFF) >> 7);
        let homes = &mut self.homes;
        self.pending.retain(|k, p| {
            let stays = k.at >> 12 != page || p.lines & line == 0;
            if !stays && let Some(h) = homes.get_mut(&k.page()) {
                h.loaded = false;
            }
            stays
        });
        let Some(keys) = self.pages.get_mut(&page) else { return };
        self.epoch += 1;
        let (blocks, homes, stats) = (&mut self.blocks, &mut self.homes, &mut self.stats);
        keys.retain(|k| {
            if blocks.get(k).is_none_or(|e| e.lines & line == 0) {
                return true;
            }
            blocks.remove(k);
            if let Some(h) = homes.get_mut(&k.page()) {
                h.links[k.word()].store(self.miss, Relaxed);
                h.copies.fill(0);
                h.loaded = false;
            }
            stats.dropped += 1;
            false
        });
    }

    /// The code for `key`, which is where `t` is.
    #[inline]
    pub fn find(&self, t: &Thread, key: Key) -> Found {
        let c = &t.chain[chain_slot(key.ea, key.mode.0)];
        if t.chain_epoch == self.epoch && c.pc == key.ea && c.tag == t.chain_tag(key.mode.0) {
            return Found::Code(Compiled(c.code));
        }
        if let Some(e) = self.blocks.get(&key) {
            return Found::Code(Compiled(e.code));
        }
        // Counts that two host threads make at once may get lost.
        let heat = &self.heat[place(key.ea)];
        let n = heat.load(Relaxed) + 1;
        let hot = n >= HOT;
        heat.store(if hot { 0 } else { n }, Relaxed);
        Found::None { hot }
    }

    /// Whether [`Jit::request`] would do nothing.
    pub fn requested(&self, key: Key) -> bool {
        self.pending.contains_key(&key)
    }

    /// Have the code at `key` compiled out of its page, and whatever else the
    /// cache has for the page as it is now loaded. `stop` names words
    /// of the page that must not be compiled. Returns the 128-byte lines of
    /// the page the code comes from: [`Jit::invalidate`] has to hear of
    /// changes to them from now on. None if there is nothing to do.
    pub fn request(&mut self, key: Key, words: &[u32; PAGE], stop: impl Fn(usize) -> bool) -> Option<u32> {
        if self.pending.contains_key(&key) {
            return None;
        }
        let miss = self.miss;
        let page = key.page();
        let home = self.homes.entry(page).or_insert_with(|| Home {
            links: Box::new(std::array::from_fn(|_| AtomicU64::new(miss))),
            copies: Box::new([0; PAGE]),
            loaded: false,
        });
        // Which blocks go together depends on what was compiled before them,
        // which is not the same in every run. Those of the last run will do.
        // Spares are left alone until they are wanted themselves.
        let mut pieces = Vec::new();
        let mut kind = Kind::Read;
        let all = !home.loaded;
        if let Some(Some(cache)) = self.kept.cache.get() {
            home.loaded = true;
            let mut seen = [false; PAGE];
            pieces = cache.pieces((page.ea, page.mode.0), |p| {
                let k = page.with_word(p.entry());
                let new = (all && !p.spare || p.entry() == key.word())
                    && !seen[p.entry()]
                    && !self.blocks.contains_key(&k)
                    && !self.pending.contains_key(&k)
                    && p.fits(page, words)
                    && !p.blocks().any(|b| (b.start..b.start + b.len).any(&stop));
                seen[p.entry()] |= new;
                new
            });
            if pieces.iter().all(|p| cache.at_hand(p)) {
                kind = Kind::Load;
            }
        }
        let found = pieces.iter().any(|p| p.entry() == key.word());
        let links = home.links.as_ptr() as usize;
        let words = Arc::new(*words);
        let mut lines = 0;
        let mut add = |home: &mut Home, key, blocks: Vec<Block>| {
            home.add(&blocks);
            let l = region::lines(&blocks);
            lines |= l;
            self.last_id += 1;
            self.pending.insert(key, Pending { id: self.last_id, lines: l });
            Part { id: self.last_id, key, blocks }
        };
        for some in pieces.chunks(LOADS) {
            let parts = some.iter().map(|p| add(home, page.with_word(p.entry()), p.blocks().collect())).collect();
            self.queue.push(Job { kind, words: words.clone(), links, parts });
        }
        if !pieces.is_empty() {
            self.loading += pieces.len();
            self.asked = Instant::now();
        }
        if !found {
            let elsewhere = |i: usize| home.copies[i] >= START.saturating_add(COPIES);
            let region = Region::find(&words, key.word(), key.mode.real_mode_fetch(), &stop, elsewhere);
            if !region.blocks.is_empty() {
                let parts = vec![add(home, key, region.blocks)];
                self.queue.push(Job { kind: Kind::Compile, words, links, parts });
            }
        }
        (lines != 0).then_some(lines)
    }

    /// How many jobs for the next run have been done.
    pub fn spared(&self) -> u64 {
        self.queue.spared.load(Relaxed)
    }

    /// Wait for what comes out of the cache, which takes less time than
    /// interpreting it would.
    pub fn settle(&mut self) {
        if self.loading == 0 {
            return;
        }
        loop {
            self.poll(false);
            if self.loading == 0 || self.pending.is_empty() || self.asked.elapsed() > PATIENCE {
                return;
            }
            std::hint::spin_loop();
        }
    }

    pub fn code_bytes(&self) -> usize {
        self.used
    }

    /// Take in what the compiler threads have finished; with `wait`,
    /// everything asked for.
    pub fn poll(&mut self, wait: bool) {
        self.load();
        while !self.pending.is_empty() {
            let done = self.done.get_mut().unwrap();
            let next = if wait { done.recv().ok() } else { done.try_recv().ok() };
            let Some(all) = next else { return };
            all.into_iter().for_each(|d| self.take(d));
        }
    }

    /// Help the compiler threads load what the cache has.
    fn load(&mut self) {
        while self.loading != 0
            && let Some(job) = self.queue.load()
        {
            let (loaded, lost): (Vec<_>, Vec<_>) = job.parts.into_iter().partition(|p| {
                let d = self.loader.load(true, job.links, p, &job.words);
                d.map(|d| self.take(d)).is_some()
            });
            if !lost.is_empty() {
                self.loading -= lost.len();
                self.queue.push(Job { kind: Kind::Compile, words: job.words.clone(), links: job.links, parts: lost });
            }
            self.queue.push(Job { kind: Kind::Spare, words: job.words, links: job.links, parts: loaded });
        }
    }

    fn take(&mut self, d: Done) {
        self.stats.nanos += d.nanos;
        self.loading -= d.known as usize;
        // Its code may have changed since.
        if self.pending.get(&d.key).is_none_or(|p| p.id != d.id) {
            return;
        }
        let lines = self.pending.remove(&d.key).unwrap().lines;
        let at = self.used.next_multiple_of(64);
        if at + d.code.len() > ARENA {
            self.clear();
            return;
        }
        // SAFETY: in the arena, behind all code in use.
        let code = unsafe {
            let p = self.arena.as_mut_ptr::<u8>().add(at);
            std::ptr::copy_nonoverlapping(d.code.as_ptr(), p, d.code.len());
            p as Code
        };
        self.used = at + d.code.len();
        self.stats.compiled += 1;
        self.stats.kept += d.kept as u64;
        self.stats.insns += d.insns;
        self.stats.host_bytes += d.code.len() as u64;
        if let Some(h) = self.homes.get(&d.key.page()) {
            h.links[d.key.word()].store(code, Relaxed);
        }
        self.blocks.insert(d.key, Entry { code, lines });
        self.pages.entry(d.key.at >> 12).or_default().push(d.key);
    }

    /// Run compiled code for at most `limit` instructions. The thread's
    /// `icount` includes them afterwards.
    pub fn run(&self, code: Compiled, t: &mut Thread, bus: &mut dyn Bus, limit: u64) -> Ran {
        let before = t.icount;
        let mode = Mode::of(t);
        if t.chain_epoch != self.epoch {
            t.chain_epoch = self.epoch;
            t.chain_flush();
        }
        t.chain[chain_slot(t.pc, mode.0)] = Chain { pc: t.pc, tag: t.chain_tag(mode.0), code: code.0 };
        let thread: *mut Thread = t;
        let limit = limit.min(i32::MAX as u64) as i32;
        let mut ctx = Ctx { value: [0; 2], left: limit, unused: 0, thread, bus, mode, halt: None };
        // SAFETY: the code came from `compile`, for this thread's current
        // mode, and only touches the thread, the context and pages the bus
        // gave out through `ram_page`.
        let flags = unsafe { (self.enter)(code.0, thread, &mut ctx) };
        let insns = (limit - ctx.unused - ctx.left) as u64;
        t.icount = before + insns;
        Ran { insns, bail: flags & BAIL != 0, halt: ctx.halt }
    }
}

impl Drop for Jit {
    /// The next one can only use the cache when the compiler threads are gone.
    fn drop(&mut self) {
        self.queue.close();
        self.done = Mutex::new(mpsc::channel().1);
        for c in self.compilers.drain(..) {
            let _ = c.join();
        }
    }
}

/// Where to count in [`Jit::heat`].
fn place(ea: u64) -> usize {
    ((ea >> 2) ^ (ea >> 16)) as usize & (HEAT - 1)
}

/// Keys are close together, and there are millions of lookups a second.
#[derive(Default)]
struct KeyHasher(u64);

impl Hasher for KeyHasher {
    fn finish(&self) -> u64 {
        self.0
    }
    fn write(&mut self, bytes: &[u8]) {
        bytes.iter().for_each(|&b| self.write_u64(b as u64));
    }
    fn write_u8(&mut self, v: u8) {
        self.write_u64(v as u64);
    }
    fn write_u32(&mut self, v: u32) {
        self.write_u64(v as u64);
    }
    fn write_u64(&mut self, v: u64) {
        let x = (self.0 ^ v).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        self.0 = x ^ x >> 32;
    }
}

/// The cache, opened by a compiler thread.
struct Kept {
    dir: Option<PathBuf>,
    cache: OnceLock<Option<Cache>>,
}

impl Kept {
    /// Without one things work as well, only slower.
    fn open(&self, isa: &OwnedTargetIsa) -> Option<&Cache> {
        let open = |dir: &PathBuf| {
            // Together with `name`, everything that decides what code looks like.
            let mut id = Sha1::new();
            id.update(env!("XE_JIT_BUILD"));
            id.update([cfg!(debug_assertions) as u8]);
            id.update(isa.flags().to_string());
            isa.isa_flags().iter().for_each(|f| id.update(f.to_string()));
            Cache::open(dir, &id.finalize().into(), cache::LIMIT).ok()?
        };
        self.cache.get_or_init(|| self.dir.as_ref().and_then(open)).as_ref()
    }

    /// What was hot before counts as hot from the start.
    fn warm(&self, heat: &[AtomicU8]) {
        if let Some(Some(c)) = self.cache.get() {
            c.wanted().into_iter().for_each(|ea| heat[place(ea)].store(HOT - 1, Relaxed));
        }
    }
}

/// Host code that does not yet know where the [`Symbol`]s are.
struct Unlinked {
    /// Offset of an address in the code, and which.
    symbols: Vec<(u32, u32)>,
    code: Vec<u8>,
}

impl Unlinked {
    fn link(mut self, addrs: &[usize; SYMBOLS]) -> Vec<u8> {
        for (at, s) in self.symbols {
            self.code[at as usize..at as usize + 8].copy_from_slice(&addrs[s as usize].to_le_bytes());
        }
        self.code
    }

    fn save(&self) -> Vec<u8> {
        let words = std::iter::once(self.symbols.len() as u32).chain(self.symbols.iter().flat_map(|&(at, s)| [at, s]));
        words.flat_map(u32::to_le_bytes).chain(self.code.iter().copied()).collect()
    }

    fn load(data: &[u8]) -> Option<Self> {
        let (n, rest) = data.split_first_chunk()?;
        let (symbols, code) = rest.split_at_checked(8 * u32::from_le_bytes(*n) as usize)?;
        let word = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
        let symbols = symbols.chunks_exact(8).map(|b| (word(&b[..4]), word(&b[4..]))).collect();
        Some(Unlinked { symbols, code: code.to_vec() })
    }
}

/// Gets code out of the cache.
struct Loader {
    kept: Arc<Kept>,
    reader: Option<File>,
}

impl Loader {
    fn load(&mut self, known: bool, links: usize, part: &Part, words: &[u32; PAGE]) -> Option<Done> {
        let start = Instant::now();
        let cache = self.kept.cache.get()?.as_ref()?;
        let (page, mode) = (part.key.page().ea, part.key.mode);
        let name = name(page, mode, part.blocks.iter().cloned(), words);
        let code = cache.get(&mut self.reader, (page, mode.0), &name, Unlinked::load)?;
        Some(part.done(code, links, known, true, start))
    }
}

impl Part {
    fn done(&self, code: Unlinked, links: usize, known: bool, kept: bool, start: Instant) -> Done {
        let mut addrs = [0; SYMBOLS];
        addrs[Symbol::Read as usize] = slow_read as *const () as usize;
        addrs[Symbol::Write as usize] = slow_write as *const () as usize;
        addrs[Symbol::Reserve as usize] = reserve as *const () as usize;
        addrs[Symbol::StoreReserved as usize] = store_reserved as *const () as usize;
        addrs[Symbol::Interp as usize] = interpret as *const () as usize;
        addrs[Symbol::Clock as usize] = clock as *const () as usize;
        addrs[Symbol::Links as usize] = links;
        Done {
            id: self.id,
            key: self.key,
            code: code.link(&addrs),
            known,
            kept,
            insns: self.blocks.iter().map(|b| b.len as u64).sum(),
            nanos: start.elapsed().as_nanos() as u64,
        }
    }
}

struct Compiler {
    isa: OwnedTargetIsa,
    fctx: FunctionBuilderContext,
    cctx: cranelift_codegen::Context,
    loader: Loader,
}

impl Compiler {
    fn new(isa: OwnedTargetIsa, kept: Arc<Kept>) -> Self {
        Compiler {
            isa,
            fctx: FunctionBuilderContext::new(),
            cctx: cranelift_codegen::Context::new(),
            loader: Loader { kept, reader: None },
        }
    }

    fn compile(&mut self, job: &Job, part: &Part) -> Done {
        let start = Instant::now();
        if let Some(d) = self.loader.load(job.kind != Kind::Compile, job.links, part, &job.words) {
            return d;
        }
        let new = self.translate(&job.words, part.key.page().ea, part.key.mode, &part.blocks, false);
        part.done(new, job.links, job.kind != Kind::Compile, false, start)
    }

    /// Compiles `blocks` and keeps the result.
    fn translate(&mut self, words: &[u32; PAGE], page: u64, mode: Mode, blocks: &[Block], spare: bool) -> Unlinked {
        let input = Input {
            words,
            region: &Region::of(blocks.to_vec()),
            page,
            mode,
            call_conv: self.isa.default_call_conv(),
            frontend: self.isa.frontend_config(),
        };
        translate::translate(&mut self.cctx.func, &mut self.fctx, &input);
        let new = self.finish();
        if let Some(cache) = self.loader.kept.open(&self.isa) {
            let name = name(page, mode, blocks.iter().cloned(), words);
            // It is no worse than not having it if the disk is full.
            let _ = cache.put((page, mode.0), name, spare, blocks, &new.save());
        }
        new
    }

    /// Has the cache keep `part` for the modes it may run in next time as
    /// well. Programs get floating point and vectors enabled when they first
    /// use them, so where that is depends on how threads took turns.
    fn spare(&mut self, words: &[u32; PAGE], part: &Part) {
        let kept = self.loader.kept.clone();
        let Some(Some(cache)) = kept.cache.get() else { return };
        let (own, mode) = (part.key.page().ea, part.key.mode);
        let _ = cache.used((own, mode.0), &name(own, mode, part.blocks.iter().cloned(), words));
        let used = part.blocks.iter().flat_map(|b| &words[b.start..b.start + b.len]).fold(0, |u, &w| u | region::units(w));
        for units in (0..4).map(|n| n << 5).filter(|n| used & !n == 0) {
            let key = Key { mode: Mode(part.key.mode.0 & 0x1F | units), ..part.key };
            let page = key.page();
            if cache.pieces((page.ea, key.mode.0), |p| p.entry() == key.word() && p.fits(page, words)).is_empty() {
                self.translate(words, page.ea, key.mode, &part.blocks, true);
            }
        }
    }

    /// The host code of the function in `cctx`, which is empty afterwards.
    fn finish(&mut self) -> Unlinked {
        let code = match self.cctx.compile(&*self.isa, &mut ControlPlane::default()) {
            Ok(c) => c,
            Err(e) => panic!("{:?}\n{}", e.inner, e.func.display()),
        };
        let mut bytes = code.code_buffer().to_vec();
        let marks = PREFETCH.map(|m| MaybeRelSourceLoc::abs(SourceLoc::new(m)));
        for s in code.buffer.get_srclocs_sorted().iter().filter(|s| marks.contains(&s.loc)) {
            translate::make_prefetch(&mut bytes[s.start as usize..s.end as usize]);
        }
        let relocs = code.buffer.relocs().to_vec();
        let names = self.cctx.func.params.user_named_funcs();
        let symbols = relocs.iter().map(|r| match r {
            MachReloc { offset, kind: Reloc::Abs8, target: RelocTarget::ExternalName(ExternalName::User(n)), addend: 0 } => {
                (*offset, names[*n].index)
            }
            _ => panic!("compiled code must stand alone: {r:?}"),
        });
        let symbols = symbols.collect();
        self.cctx.clear();
        Unlinked { symbols, code: bytes }
    }
}

impl Piece {
    /// Whether it was made from what is in `words` now.
    fn fits(&self, page: Key, words: &[u32; PAGE]) -> bool {
        name(page.ea, page.mode, self.blocks(), words) == self.name
    }
}

/// Everything a translation depends on.
fn name(page: u64, mode: Mode, blocks: impl Iterator<Item = Block>, words: &[u32; PAGE]) -> Hash {
    let mut all = Vec::with_capacity(1024);
    all.extend(page.to_le_bytes());
    all.push(mode.0);
    for b in blocks {
        all.extend((b.start as u32).to_le_bytes());
        all.extend((b.len as u32).to_le_bytes());
        words[b.start..b.start + b.len].iter().for_each(|w| all.extend(w.to_le_bytes()));
    }
    Sha1::digest(&all).into()
}

/// `how`: size, and 0x100 for little-endian. Nonzero if the interpreter
/// has to do the access.
unsafe extern "C" fn slow_read(ctx: *mut Ctx, ea: u64, how: u64, _: u64) -> u32 {
    let ctx = unsafe { &mut *ctx };
    let (t, bus) = unsafe { (&mut *ctx.thread, &mut *ctx.bus) };
    let size = (how & 0xFF) as usize;
    let Some(pa) = t.fast_access(bus, ea, size, false) else { return 1 };
    if size == 16 {
        let mut b = [0u8; 16];
        let r = bus.read(pa, &mut b);
        ctx.value = [0, 8].map(|k| u64::from_le_bytes(b[k..k + 8].try_into().unwrap()));
        return r.is_err() as u32;
    }
    let mut b = [0u8; 8];
    let r = if how & 0x100 != 0 {
        let r = bus.read(pa, &mut b[..size]);
        ctx.value[0] = u64::from_le_bytes(b);
        r
    } else {
        let r = bus.read(pa, &mut b[8 - size..]);
        ctx.value[0] = u64::from_be_bytes(b);
        r
    };
    r.is_err() as u32
}

/// Flag for [`slow_write`]: the bytes are in [`Ctx::value`], from `v` on.
pub(crate) const PART: u64 = 0x200;

unsafe extern "C" fn slow_write(ctx: *mut Ctx, ea: u64, how: u64, v: u64) -> u32 {
    let ctx = unsafe { &mut *ctx };
    let (t, bus) = unsafe { (&mut *ctx.thread, &mut *ctx.bus) };
    let size = (how & 0xFF) as usize;
    let Some(pa) = t.fast_access(bus, ea, size, true) else { return 1 };
    let r = if size == 128 {
        bus.write(pa, &[0; 128])
    } else if size == 16 || how & PART != 0 {
        let mut b = [0u8; 16];
        b[..8].copy_from_slice(&ctx.value[0].to_le_bytes());
        b[8..].copy_from_slice(&ctx.value[1].to_le_bytes());
        let from = if how & PART != 0 { v as usize } else { 0 };
        bus.write(pa, &b[from..from + size])
    } else if how & 0x100 != 0 {
        bus.write(pa, &v.to_le_bytes()[..size])
    } else {
        bus.write(pa, &v.to_be_bytes()[8 - size..])
    };
    if bus.attention() {
        ctx.stop();
    }
    r.is_err() as u32
}

unsafe extern "C" fn reserve(ctx: *mut Ctx, ea: u64, size: u64, _: u64) -> u32 {
    let ctx = unsafe { &mut *ctx };
    let (t, bus) = unsafe { (&mut *ctx.thread, &mut *ctx.bus) };
    let Some(v) = t.try_load_reserved(bus, ea, size as usize) else { return 1 };
    ctx.value[0] = v;
    0
}

/// Leaves whether it stored in [`Ctx::value`].
unsafe extern "C" fn store_reserved(ctx: *mut Ctx, ea: u64, size: u64, v: u64) -> u32 {
    let ctx = unsafe { &mut *ctx };
    let (t, bus) = unsafe { (&mut *ctx.thread, &mut *ctx.bus) };
    let Some(ok) = t.try_store_conditional(bus, ea, size as usize, v) else { return 1 };
    ctx.value[0] = ok as u64;
    if bus.attention() {
        ctx.stop();
    }
    0
}

unsafe extern "C" fn clock(ctx: *mut Ctx, _: u64, _: u64, _: u64) -> u32 {
    let ctx = unsafe { &mut *ctx };
    let (t, bus) = unsafe { (&mut *ctx.thread, &mut *ctx.bus) };
    t.tick(bus.passed());
    if t.interrupt_due() {
        ctx.stop();
    }
    0
}

/// Run one instruction. 0: go on after it, 1: leave the region, 2: the
/// machine halted on it.
unsafe extern "C" fn interpret(ctx: *mut Ctx, w: u32) -> u32 {
    let ctx = unsafe { &mut *ctx };
    let (t, bus) = unsafe { (&mut *ctx.thread, &mut *ctx.bus) };
    let next = t.ea(t.pc.wrapping_add(4));
    if let Err(h) = t.execute_at_pc(bus, w) {
        ctx.halt = Some(h);
        return 2;
    }
    let go = t.pc == next && Mode::of(t) == ctx.mode && t.event.is_none() && !t.yield_hint && !t.interrupt_due() && !bus.attention();
    !go as u32
}
