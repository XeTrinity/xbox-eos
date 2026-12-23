//! Recompiles PowerPC code to host code, a few hundred instructions at a
//! time, with Cranelift.
//!
//! Compiled code does exactly what the interpreter would: the same
//! registers, memory, order of device accesses and instruction count, so a
//! run may switch between the two at any instruction.
//!
//! Host code is position-dependent only through absolute helper addresses
//! and is never freed on its own: when the guest has rewritten code its
//! blocks are forgotten, and when the arena is full it starts over.
//!
//! Compiling happens on other threads. When its results arrive depends on
//! the host, and changes nothing but speed.

mod region;
mod translate;
mod vmx;

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, mpsc};

use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::isa::OwnedTargetIsa;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::FunctionBuilderContext;
use xe_cpu::state::{CHAIN_SIZE, Chain};
use xe_cpu::{Bus, Halt, Thread, msr};

pub use region::PAGE;
use region::Region;
use translate::{BAIL, Helpers, Input};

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
}

/// What helpers called from compiled code work on.
#[repr(C)]
struct Ctx<'a> {
    /// Result of a slow load, or 16 bytes to store, in memory order.
    value: [u64; 2],
    thread: *mut Thread,
    bus: *mut (dyn Bus + 'a),
    mode: Mode,
    halt: Option<Halt>,
    /// Instructions that may run before control goes back to [`Jit::run`].
    limit: u64,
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
const HOT: u8 = 100;
const HEAT: usize = 1 << 16;
const ARENA: usize = 512 << 20;
/// Times an instruction is compiled as part of code that starts elsewhere.
/// Less makes loops come apart, more fills the host's caches with copies.
const COPIES: u8 = 4;
/// In [`Home::copies`]: a block starts here.
const START: u8 = 0x80;

pub enum Found {
    Code(Compiled),
    /// Not compiled; `hot` says it is time to ask for it.
    None { hot: bool },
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
}

struct Job {
    id: u64,
    key: Key,
    words: [u32; PAGE],
    region: Region,
    /// Address of [`Home::links`].
    links: usize,
}

struct Done {
    id: u64,
    key: Key,
    code: Vec<u8>,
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
    pages: HashMap<u32, Vec<Key>>,
    /// How often code that is not compiled was wanted, by a hash of its key.
    heat: Box<[AtomicU8]>,
    pending: HashMap<Key, Pending>,
    last_id: u64,
    jobs: mpsc::Sender<Box<Job>>,
    done: Mutex<mpsc::Receiver<Done>>,
    pub stats: Stats,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub compiled: u64,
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
    /// With `threads` threads that compile.
    pub fn new(threads: usize) -> Result<Self, String> {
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
        let mut c = Compiler::new(isa.clone());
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
        let enter = unsafe { std::mem::transmute::<*mut u8, Enter>(place(c.finish())) };
        translate::miss(&mut c.cctx.func, &mut c.fctx, isa.frontend_config());
        let miss = place(c.finish()) as Code;
        let (jobs, queue) = mpsc::channel::<Box<Job>>();
        let queue = Arc::new(Mutex::new(queue));
        let (finished, done) = mpsc::channel();
        for _ in 0..threads {
            let (queue, finished, mut c) = (queue.clone(), finished.clone(), Compiler::new(isa.clone()));
            let work = move || {
                loop {
                    let next = queue.lock().unwrap().recv();
                    let Ok(job) = next else { return };
                    if finished.send(c.compile(&job)).is_err() {
                        return;
                    }
                }
            };
            std::thread::Builder::new().name("recompiler".into()).spawn(work).map_err(|e| e.to_string())?;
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
            pages: HashMap::new(),
            heat: (0..HEAT).map(|_| AtomicU8::new(0)).collect(),
            pending: HashMap::new(),
            last_id: 0,
            jobs,
            done: Mutex::new(done),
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
        self.heat.iter_mut().for_each(|h| *h.get_mut() = 0);
        self.pending.clear();
    }

    /// Forget the blocks that hold code from the 128-byte line at `at`.
    pub fn invalidate(&mut self, at: u32) {
        let page = at >> 12;
        let line = 1u32 << ((at & 0xFFF) >> 7);
        self.pending.retain(|k, p| k.at >> 12 != page || p.lines & line == 0);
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
            }
            stats.dropped += 1;
            false
        });
    }

    /// The code for `key`, which is where `t` is.
    #[inline]
    pub fn find(&self, t: &Thread, key: Key) -> Found {
        let c = &t.chain[(key.ea >> 2) as usize & (CHAIN_SIZE - 1)];
        if t.chain_epoch == self.epoch && c.pc == key.ea && c.tag == t.chain_tag(key.mode.0) {
            return Found::Code(Compiled(c.code));
        }
        if let Some(e) = self.blocks.get(&key) {
            return Found::Code(Compiled(e.code));
        }
        // Counts that two host threads make at once may get lost.
        let heat = &self.heat[hash(&key) & (HEAT - 1)];
        let n = heat.load(Relaxed) + 1;
        let hot = n >= HOT;
        heat.store(if hot { 0 } else { n }, Relaxed);
        Found::None { hot }
    }

    /// Have the code at `key` compiled out of its page. `stop` names words
    /// of the page that must not be compiled. Returns the 128-byte lines of
    /// the page the code comes from: [`Jit::invalidate`] has to hear of
    /// changes to them from now on. None if there is nothing to do.
    pub fn request(&mut self, key: Key, words: &[u32; PAGE], stop: impl Fn(usize) -> bool) -> Option<u32> {
        if self.pending.contains_key(&key) {
            return None;
        }
        let miss = self.miss;
        let home = self.homes.entry(key.page()).or_insert_with(|| Home {
            links: Box::new(std::array::from_fn(|_| AtomicU64::new(miss))),
            copies: Box::new([0; PAGE]),
        });
        let elsewhere = |i: usize| home.copies[i] >= START.saturating_add(COPIES);
        let region = Region::find(words, key.word(), key.mode.real_mode_fetch(), stop, elsewhere);
        if region.blocks.is_empty() {
            return None;
        }
        for b in &region.blocks {
            home.copies[b.start..b.start + b.len].iter_mut().for_each(|n| *n += (*n & !START < COPIES) as u8);
            home.copies[b.start] |= START;
        }
        let links = home.links.as_ptr() as usize;
        let lines = region.lines;
        self.last_id += 1;
        let id = self.last_id;
        self.jobs.send(Box::new(Job { id, key, words: *words, region, links })).ok()?;
        self.pending.insert(key, Pending { id, lines });
        Some(lines)
    }

    /// Take in what the compiler threads have finished; with `wait`,
    /// everything asked for.
    pub fn poll(&mut self, wait: bool) {
        while !self.pending.is_empty() {
            let done = self.done.get_mut().unwrap();
            let next = if wait { done.recv().ok() } else { done.try_recv().ok() };
            let Some(d) = next else { return };
            self.stats.nanos += d.nanos;
            // Its code may have changed since.
            if self.pending.get(&d.key).is_none_or(|p| p.id != d.id) {
                continue;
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
            self.stats.insns += d.insns;
            self.stats.host_bytes += d.code.len() as u64;
            if let Some(h) = self.homes.get(&d.key.page()) {
                h.links[d.key.word()].store(code, Relaxed);
            }
            self.blocks.insert(d.key, Entry { code, lines });
            self.pages.entry(d.key.at >> 12).or_default().push(d.key);
        }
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
        t.chain[(t.pc >> 2) as usize & (CHAIN_SIZE - 1)] = Chain { pc: t.pc, tag: t.chain_tag(mode.0), code: code.0 };
        let thread: *mut Thread = t;
        let mut ctx = Ctx { value: [0; 2], thread, bus, mode, halt: None, limit };
        // SAFETY: the code came from `compile`, for this thread's current
        // mode, and only touches the thread, the context and pages the bus
        // gave out through `ram_page`.
        let n = unsafe { (self.enter)(code.0, thread, &mut ctx) };
        let insns = n & !BAIL;
        t.icount = before + insns;
        Ran { insns, bail: n & BAIL != 0, halt: ctx.halt }
    }
}

fn hash(k: &Key) -> usize {
    ((k.ea >> 2) ^ (k.ea >> 16)) as usize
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

struct Compiler {
    isa: OwnedTargetIsa,
    fctx: FunctionBuilderContext,
    cctx: cranelift_codegen::Context,
}

impl Compiler {
    fn new(isa: OwnedTargetIsa) -> Self {
        Compiler { isa, fctx: FunctionBuilderContext::new(), cctx: cranelift_codegen::Context::new() }
    }

    fn compile(&mut self, job: &Job) -> Done {
        let start = std::time::Instant::now();
        let helpers = Helpers {
            read: slow_read as *const () as usize,
            write: slow_write as *const () as usize,
            reserve: reserve as *const () as usize,
            store_reserved: store_reserved as *const () as usize,
            interp: interpret as *const () as usize,
        };
        translate::translate(
            &mut self.cctx.func,
            &mut self.fctx,
            &Input {
                words: &job.words,
                region: &job.region,
                page: job.key.ea & !0xFFF,
                mode: job.key.mode,
                helpers: &helpers,
                links: job.links,
                call_conv: self.isa.default_call_conv(),
                frontend: self.isa.frontend_config(),
            },
        );
        let code = self.finish();
        let insns = job.region.blocks.iter().map(|b| b.len as u64).sum();
        Done { id: job.id, key: job.key, code, insns, nanos: start.elapsed().as_nanos() as u64 }
    }

    /// The host code of the function in `cctx`, which is empty afterwards.
    fn finish(&mut self) -> Vec<u8> {
        let code = match self.cctx.compile(&*self.isa, &mut ControlPlane::default()) {
            Ok(c) => c,
            Err(e) => panic!("{:?}\n{}", e.inner, e.func.display()),
        };
        assert!(code.buffer.relocs().is_empty(), "compiled code must stand alone");
        let bytes = code.code_buffer().to_vec();
        self.cctx.clear();
        bytes
    }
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
        ctx.limit = 0;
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
        ctx.limit = 0;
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
    let go = t.pc == next
        && Mode::of(t) == ctx.mode
        && t.event.is_none()
        && !t.yield_hint
        && !t.interrupt_due()
        && !bus.attention();
    !go as u32
}
