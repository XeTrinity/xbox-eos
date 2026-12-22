//! Recompiles PowerPC code to host code, a few hundred instructions at a
//! time, with Cranelift.
//!
//! Compiled code does exactly what the interpreter would: the same
//! registers, memory, order of device accesses and instruction count, so a
//! run may switch between the two at any instruction.
//!
//! Host code is position-dependent only through absolute helper addresses
//! and is never freed on its own: when the arena is full, or the guest has
//! rewritten code, blocks are forgotten, and the arena starts over when
//! nothing in it is running.

mod region;
mod translate;
mod vmx;

use std::collections::HashMap;

use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::isa::OwnedTargetIsa;
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::FunctionBuilderContext;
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
        Mode(bit(msr::DR, 0) | bit(msr::HV, 1) | bit(msr::SF, 2) | bit(msr::PR, 3) | bit(msr::IR, 4) | bit(msr::FP, 5) | vmx << 6)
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

/// What helpers called from compiled code work on.
#[repr(C)]
struct Ctx<'a> {
    /// Result of a slow load, or 16 bytes to store, in memory order.
    value: [u64; 2],
    thread: *mut Thread,
    bus: *mut (dyn Bus + 'a),
    mode: Mode,
    halt: Option<Halt>,
}

type Code = unsafe extern "C" fn(*mut Thread, *mut Ctx, u64) -> u64;

/// How a run of compiled code ended.
#[derive(Debug)]
pub struct Ran {
    pub insns: u64,
    /// The interpreter has to do the next instruction.
    pub bail: bool,
    pub halt: Option<Halt>,
}

/// Runs between a block's first sight and its translation.
const HOT: u32 = 40;
const FRONT: usize = 1 << 14;
const ARENA: usize = 64 << 20;

#[derive(Clone, Copy)]
struct Front {
    key: Key,
    code: Option<Code>,
    heat: u32,
}

const NO_KEY: Key = Key { ea: u64::MAX, at: u32::MAX, mode: Mode(0) };
const EMPTY: Front = Front { key: NO_KEY, code: None, heat: 0 };

pub enum Found {
    Code(Compiled),
    /// Not compiled; `hot` says it is worth it by now.
    None { hot: bool },
}

#[derive(Clone, Copy)]
pub struct Compiled(Code);

struct Entry {
    code: Code,
    lines: u32,
}

pub struct Jit {
    isa: OwnedTargetIsa,
    fctx: FunctionBuilderContext,
    cctx: cranelift_codegen::Context,
    arena: region_alloc::Allocation,
    used: usize,
    blocks: HashMap<Key, Entry>,
    /// Keys of the blocks in each page of code.
    pages: HashMap<u32, Vec<Key>>,
    front: Box<[Front]>,
    pub stats: Stats,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct Stats {
    pub compiled: u64,
    pub insns: u64,
    pub host_bytes: u64,
    pub dropped: u64,
    pub nanos: u64,
}

// The arena and the function pointers into it belong to the Jit.
unsafe impl Send for Jit {}

impl Jit {
    pub fn new() -> Result<Self, String> {
        let mut flags = settings::builder();
        // Optimizing takes longer to compile and the result is no faster.
        for (k, v) in [("opt_level", "none"), ("enable_probestack", "false"), ("enable_verifier", if cfg!(debug_assertions) { "true" } else { "false" })] {
            flags.set(k, v).map_err(|e| e.to_string())?;
        }
        let isa = cranelift_native::builder()?.finish(settings::Flags::new(flags)).map_err(|e| e.to_string())?;
        let arena = region_alloc::alloc(ARENA, region_alloc::Protection::READ_WRITE_EXECUTE).map_err(|e| e.to_string())?;
        Ok(Jit {
            isa,
            fctx: FunctionBuilderContext::new(),
            cctx: cranelift_codegen::Context::new(),
            arena,
            used: 0,
            blocks: HashMap::new(),
            pages: HashMap::new(),
            front: vec![EMPTY; FRONT].into(),
            stats: Stats::default(),
        })
    }

    /// Forget everything.
    pub fn clear(&mut self) {
        self.used = 0;
        self.blocks.clear();
        self.pages.clear();
        self.front.fill(EMPTY);
    }

    /// Forget the blocks that hold code from the 128-byte line at `at`.
    pub fn invalidate(&mut self, at: u32) {
        let page = at >> 12;
        let line = 1u32 << ((at & 0xFFF) >> 7);
        let Some(keys) = self.pages.get_mut(&page) else { return };
        let (blocks, front, stats) = (&mut self.blocks, &mut self.front, &mut self.stats);
        keys.retain(|k| {
            if blocks.get(k).is_none_or(|e| e.lines & line == 0) {
                return true;
            }
            blocks.remove(k);
            let f = &mut front[slot(k)];
            if f.key == *k {
                *f = EMPTY;
            }
            stats.dropped += 1;
            false
        });
    }

    #[inline]
    pub fn find(&mut self, key: Key) -> Found {
        let f = &mut self.front[slot(&key)];
        if f.key != key {
            *f = Front { key, code: self.blocks.get(&key).map(|e| e.code), heat: 0 };
        }
        match f.code {
            Some(c) => Found::Code(Compiled(c)),
            None => {
                f.heat += 1;
                Found::None { hot: f.heat == HOT }
            }
        }
    }

    /// Compile the code at `key` out of its page. `stop` names words of the
    /// page that must not be compiled. Returns the 128-byte lines of the
    /// page now compiled, or None if there is nothing to compile.
    pub fn compile(&mut self, key: Key, words: &[u32; PAGE], stop: impl Fn(usize) -> bool) -> Option<u32> {
        let start = std::time::Instant::now();
        let entry = (key.ea & 0xFFF) as usize / 4;
        let region = Region::find(words, entry, key.mode.real_mode_fetch(), stop);
        if region.blocks.is_empty() {
            return None;
        }
        self.cctx.clear();
        let helpers = Helpers {
            read: slow_read as *const () as usize,
            write: slow_write as *const () as usize,
            interp: interpret as *const () as usize,
        };
        translate::translate(
            &mut self.cctx.func,
            &mut self.fctx,
            &Input {
                words,
                region: &region,
                page: key.ea & !0xFFF,
                mode: key.mode,
                helpers: &helpers,
                call_conv: self.isa.default_call_conv(),
                frontend: self.isa.frontend_config(),
            },
        );
        let code = match self.cctx.compile(&*self.isa, &mut ControlPlane::default()) {
            Ok(c) => c,
            Err(e) => panic!("compiling {key:x?}: {:?}\n{}", e.inner, e.func.display()),
        };
        assert!(code.buffer.relocs().is_empty(), "compiled code must stand alone");
        let bytes = code.code_buffer();
        let at = self.used.next_multiple_of(64);
        if at + bytes.len() > ARENA {
            // The caller finds the block gone and compiles it again later.
            self.clear();
            return None;
        }
        let host = unsafe {
            let p = self.arena.as_mut_ptr::<u8>().add(at);
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            std::mem::transmute::<*mut u8, Code>(p)
        };
        self.used = at + bytes.len();
        self.stats.compiled += 1;
        self.stats.insns += region.blocks.iter().map(|b| b.len as u64).sum::<u64>();
        self.stats.host_bytes += bytes.len() as u64;
        self.blocks.insert(key, Entry { code: host, lines: region.lines });
        self.pages.entry(key.at >> 12).or_default().push(key);
        self.front[slot(&key)] = Front { key, code: Some(host), heat: 0 };
        self.stats.nanos += start.elapsed().as_nanos() as u64;
        Some(region.lines)
    }

    /// Run compiled code for at most `limit` instructions. The thread's
    /// `icount` includes them afterwards.
    pub fn run(&self, code: Compiled, t: &mut Thread, bus: &mut dyn Bus, limit: u64) -> Ran {
        let before = t.icount;
        let mode = Mode::of(t);
        let thread: *mut Thread = t;
        let mut ctx = Ctx { value: [0; 2], thread, bus, mode, halt: None };
        // SAFETY: the code came from `compile`, for this thread's current
        // mode, and only touches the thread, the context and pages the bus
        // gave out through `ram_page`.
        let n = unsafe { (code.0)(thread, &mut ctx, limit) };
        let insns = n & !BAIL;
        t.icount = before + insns;
        Ran { insns, bail: n & BAIL != 0, halt: ctx.halt }
    }
}

fn slot(k: &Key) -> usize {
    ((k.ea >> 2) ^ (k.ea >> 16)) as usize & (FRONT - 1)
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

unsafe extern "C" fn slow_write(ctx: *mut Ctx, ea: u64, how: u64, v: u64) -> u32 {
    let ctx = unsafe { &mut *ctx };
    let (t, bus) = unsafe { (&mut *ctx.thread, &mut *ctx.bus) };
    let size = (how & 0xFF) as usize;
    let Some(pa) = t.fast_access(bus, ea, size, true) else { return 1 };
    let r = if size == 128 {
        bus.write(pa, &[0; 128])
    } else if size == 16 {
        let mut b = [0u8; 16];
        b[..8].copy_from_slice(&ctx.value[0].to_le_bytes());
        b[8..].copy_from_slice(&ctx.value[1].to_le_bytes());
        bus.write(pa, &b)
    } else if how & 0x100 != 0 {
        bus.write(pa, &v.to_le_bytes()[..size])
    } else {
        bus.write(pa, &v.to_be_bytes()[8 - size..])
    };
    r.is_err() as u32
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
