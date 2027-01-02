//! The Xbox 360 machine: the SoC's physical address map and devices, and a
//! boot harness that starts the NAND boot chain.
//!
//! Devices are added as the boot code asks for them. Any access to an
//! address no device claims stops the machine (in strict mode), so every
//! halt names the next piece of hardware to build.

pub mod ata;
pub mod audio;
pub mod code;
pub mod content;
pub mod disc;
pub mod disc_volume;
pub mod disk;
pub mod disk_image;
pub mod display;
pub mod dma;
pub mod dvd;
pub mod dvd_auth;
pub mod edram_link;
pub mod emmc;
pub mod enet;
pub mod fatx;
pub mod fuses;
pub mod game_disc;
pub mod gpu;
pub mod hle;
pub mod host_file;
pub mod iic;
pub mod menu;
pub mod pace;
pub mod package;
pub mod pad;
mod parallel;
pub mod pci;
mod pool;
pub mod sata;
pub mod screen;
pub mod sfcx;
pub mod smc;
pub mod soc;
pub mod state_file;
pub mod tray;
pub mod usb;
pub mod usb_disk;
pub mod usb_volume;
pub mod xma;
pub mod xsm3;

use std::collections::VecDeque;
use std::path::PathBuf;

use xe_cpu::{Bus, Event, Fast, Halt, Thread, ctrl, irq, msr, spr, tscr};
use xe_gpu::host::{Claims, Held};
use xe_jit::{Found, Jit, Key, Mode};

use pace::Pace;

pub use parallel::Load;
pub use soc::{Soc, Watch, phys};
pub use xe_state::State;

/// Identifies save states. Change the last digits whenever what a state holds
/// changes.
const STATE_FORMAT: u64 = 0x7865_6F73_0000_0048;

/// Hardware threads: three cores, two threads each.
pub const THREADS: usize = 6;

/// Instructions a thread runs before the scheduler moves on (fewer when it
/// signals a spin-wait or suspends itself).
pub const QUANTUM: u64 = 2048;

/// Time base ticks between clock interrupts. The kernel's tick handler
/// advances its clock by 1 ms per interrupt; the real time base runs at
/// 50 MHz, so 1 ms is 50,000 ticks.
pub const CLOCK_PERIOD: u64 = 50_000;
/// Instructions each running thread executes per time base tick. A tick
/// is 64 cycles of the 3.2 GHz CPU; this assumes about one instruction
/// every four cycles.
pub const INSNS_PER_TICK: u64 = 16;
/// A slice this short that ends in a spin-wait hint counts as idle.
const SPIN_SLICE: u64 = 64;
const STAGE_EVERY: u64 = 1 << 16;
/// Most ticks to skip when every thread spins and the clock is off.
const SPIN_SKIP: u64 = 10_000;
/// Most ticks to skip for a spin-wait hint of the only thread that runs. It
/// checks what it waits for between hints, so this is kept short.
const LONE_SKIP: u64 = 64;
/// The PCI bridge interrupt the clock uses.
pub const CLOCK_IRQ: u64 = 0;
/// Time-base ticks between retries of a GPU command processor parked
/// on a wait packet.
const GPU_POLL: u64 = 5_000;

/// The six CPU threads wired to the SoC, plus a trace of recent
/// instructions.
///
/// Threads run round-robin in slices on one host thread, so runs are
/// deterministic, unless [`Machine::parallel`] is set. Time is shared: after each slice every thread's time
/// base and decrementers advance by the slice's share of machine time (the
/// running threads work side by side on the real chip).
pub struct Machine {
    pub cpus: Vec<Thread>,
    /// The thread that ran most recently (the one a halt or breakpoint is
    /// about).
    pub cur: usize,
    /// Instructions retired by all threads together.
    pub icount: u64,
    pub soc: Soc,
    /// The most recent (thread, pc, instruction) triples, for post-mortems.
    pub trace: VecDeque<(u8, u64, u32)>,
    pub trace_len: usize,
    /// First arrival at each boot stage: (instruction count, stage).
    pub stages: Vec<(u64, Stage)>,
    /// The stage running now (sampled every 256 instructions).
    pub stage: Stage,
    cba_relocated: bool,
    /// High-level stand-ins for guest routines, see [`hle`].
    pub hooks: Vec<hle::Hook>,
    /// What the stand-ins did: (instruction count, description).
    pub hle_log: Vec<(u64, String)>,
    /// Thread starts, suspends and wakes: (instruction count, description).
    pub thread_log: Vec<(u64, String)>,
    next: usize,
    /// A thread that a breakpoint stopped, and how much of its slice was
    /// over. It goes on with the rest, or who stops often gets nothing done.
    stopped: (usize, u64),
    /// A thread that runs before any other does, and for how long.
    ahead: (usize, u64),
    time_acc: u64,
    clock_acc: u64,
    gpu_acc: u64,
    /// Instructions in this address range are left out of the trace (an
    /// idle loop, say), so the trace keeps the last real work.
    pub trace_skip: Vec<(u64, u64)>,
    /// The most recent calls (bl / bctrl / bclrl): thread, instruction
    /// count, call site, target, r3, r4, r5 at entry. Off when the length
    /// is 0.
    pub calls: VecDeque<Call>,
    pub calls_len: usize,
    /// Stores that matched `soc.watch`: thread, instruction count, pc,
    /// physical address, data.
    pub watch_log: Vec<(u8, u64, u64, u64, Vec<u8>)>,
    /// Only stop at breakpoints on this thread.
    pub bp_thread: Option<usize>,
    /// Clock interrupts delivered.
    pub clock_ticks: u64,
    /// Slices in the current round that were short spin-waits.
    spin_slices: usize,
    round_slices: usize,
    /// Time base ticks skipped because every thread was spin-waiting.
    pub skipped_ticks: u64,
    /// Run code that is used a lot as host code. The results are the same
    /// either way.
    pub recompile: bool,
    /// A folder to keep host code in for the next run.
    pub code_cache: Option<PathBuf>,
    /// Run the threads at the same time on several host threads, where no
    /// tool has to see every instruction. Such a run does not repeat
    /// exactly, and may go on past the limit for up to a round.
    pub parallel: bool,
    in_parallel: Option<parallel::Parallel>,
    /// With [`Machine::parallel`]: let time pass as it does for the host, and
    /// each thread get as far as it can. Otherwise time goes by the
    /// instructions, and threads that are ahead wait for the others.
    pub real_time: bool,
    pub pace: Pace,
    pub jit: Option<Jit>,
    /// Times recompiled code was entered from outside.
    pub entered: u64,
    /// The code map's epoch and the number of hooks compiled code goes by.
    jit_for: (u64, usize),
    /// The breakpoints compiled code leaves to the interpreter.
    jit_stops: Vec<u64>,
    /// When recompiled code was last sampled for `stage`.
    stage_at: u64,
    /// Time base ticks since this machine was made or loaded.
    pub ticks: u64,
    /// [`Machine::run`] also stops when `ticks` gets here.
    pub until: u64,
    pub load: Load,
}

/// One recorded call.
#[derive(Debug, Clone, Copy)]
pub struct Call {
    pub thread: u8,
    pub icount: u64,
    pub site: u64,
    pub target: u64,
    pub args: [u64; 3],
}

/// Whether `w` is a branch that sets the link register.
fn is_call(w: u32) -> bool {
    if w & 1 == 0 {
        return false;
    }
    match w >> 26 {
        16 | 18 => true,
        19 => matches!((w >> 1) & 0x3FF, 16 | 528),
        _ => false,
    }
}

/// Which piece of boot code is running, judged by where the CPU fetches
/// and its privilege.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Stage {
    CbA,
    CbBSram,
    CbBCacheRam,
    Cd,
    Hypervisor,
    Kernel,
    Title,
    Rom,
    Other,
}

impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Stage::CbA => "CB_A (2BL) in SRAM",
            Stage::CbBSram => "CB_B in SRAM",
            Stage::CbBCacheRam => "CB_B in cache-as-RAM (hardware init)",
            Stage::Cd => "CD (4BL) loaded by CB_B",
            Stage::Hypervisor => "hypervisor",
            Stage::Kernel => "kernel",
            Stage::Title => "programs (boot animation, dashboard, games)",
            Stage::Rom => "boot ROM",
            Stage::Other => "elsewhere",
        }
    }

    /// Short label for timelines.
    pub fn short(self) -> &'static str {
        match self {
            Stage::CbA => "CB_A",
            Stage::CbBSram => "CB_B",
            Stage::CbBCacheRam => "CB_B init",
            Stage::Cd => "CD",
            Stage::Hypervisor => "HV",
            Stage::Kernel => "Kernel",
            Stage::Title => "Title",
            Stage::Rom => "ROM",
            Stage::Other => "?",
        }
    }

    /// Classify a fetch from `ea`, which translates to `pa`, under the
    /// given MSR.
    pub fn of(ea: u64, pa: u64, msr_bits: u64) -> Stage {
        use soc::phys;
        if (phys::SRAM..phys::SRAM + phys::SRAM_SIZE).contains(&pa) || (phys::SRAM_ALIAS..phys::SRAM_ALIAS + phys::SRAM_SIZE).contains(&pa)
        {
            // CB_A relocates itself to SRAM+0xC000; CB_B runs from the start.
            if pa & 0xFFFF >= 0xC000 { Stage::CbA } else { Stage::CbBSram }
        } else if (phys::CD_LOAD..phys::CD_LOAD + 0x1_0000).contains(&pa) {
            Stage::Cd
        } else if (phys::CACHE_RAM..phys::CACHE_RAM + phys::CACHE_RAM_SIZE).contains(&pa) {
            Stage::CbBCacheRam
        } else if (phys::ROM..phys::ROM + phys::ROM_SIZE).contains(&pa) {
            Stage::Rom
        } else if msr_bits & msr::HV != 0 && msr_bits & msr::PR == 0 {
            Stage::Hypervisor
        } else if msr_bits & msr::PR != 0 || msr_bits & msr::IR != 0 && (0x8200_0000..0xA000_0000).contains(&(ea as u32)) {
            // Programs run in supervisor mode like the kernel and its
            // libraries, but load above them.
            Stage::Title
        } else if msr_bits & msr::IR != 0 {
            Stage::Kernel
        } else {
            Stage::Other
        }
    }
}

/// How a run ended.
#[derive(Debug)]
pub enum Stop {
    Halt(Halt),
    /// Ran the requested number of instructions.
    Limit,
    /// Reached a breakpoint address.
    Breakpoint(u64),
    /// Every thread is suspended and nothing is set to wake one.
    AllSuspended,
    /// The console has turned itself off, or is to start anew. This machine
    /// does not go on.
    Power(smc::Power),
}

impl Machine {
    pub fn new(soc: Soc) -> Self {
        let cpus = (0..THREADS)
            .map(|i| {
                let mut t = Thread::new(i as u64);
                if i != 0 {
                    // Parked by the boot ROM: suspended, woken by an
                    // external interrupt (an IPI) or by the core's other
                    // thread setting its CTRL enable bit. Assumed state:
                    // the 1BL is not available to show how it parks them.
                    t.running = false;
                    t.sprs[spr::TSCR as usize] = tscr::WEXT;
                }
                t
            })
            .collect();
        let mut m = Machine {
            cpus,
            cur: 0,
            icount: 0,
            soc,
            trace: VecDeque::new(),
            trace_len: 64,
            stages: Vec::new(),
            stage: Stage::Other,
            cba_relocated: false,
            hooks: Vec::new(),
            hle_log: Vec::new(),
            thread_log: Vec::new(),
            next: 0,
            stopped: (0, 0),
            ahead: (0, 0),
            time_acc: 0,
            clock_acc: 0,
            gpu_acc: 0,
            bp_thread: None,
            trace_skip: Vec::new(),
            calls: VecDeque::new(),
            calls_len: 0,
            watch_log: Vec::new(),
            clock_ticks: 0,
            spin_slices: 0,
            round_slices: 0,
            skipped_ticks: 0,
            recompile: true,
            code_cache: None,
            parallel: false,
            in_parallel: None,
            real_time: false,
            pace: Pace::new(0),
            jit: None,
            entered: 0,
            jit_for: (0, 0),
            jit_stops: Vec::new(),
            stage_at: 0,
            ticks: 0,
            until: u64::MAX,
            load: Load::default(),
        };
        for core in 0..THREADS / 2 {
            m.update_ctrl(core);
        }
        m
    }

    /// The thread that ran most recently.
    pub fn cpu(&self) -> &Thread {
        &self.cpus[self.cur]
    }

    pub fn cpu_mut(&mut self) -> &mut Thread {
        &mut self.cpus[self.cur]
    }

    pub fn running(&self) -> usize {
        self.cpus.iter().filter(|t| t.running).count()
    }

    /// Have the current thread run `insns` instructions before any other goes on.
    pub fn go_ahead(&mut self, insns: u64) {
        self.ahead = (self.cur, insns);
    }

    pub fn run(&mut self, max: u64, breakpoints: &[u64]) -> Stop {
        let stop = self.run_on(max, breakpoints);
        // In real time they go on beside the next round.
        if !self.real_time || !matches!(stop, Stop::Limit | Stop::Breakpoint(_)) {
            self.finish_graphics();
        }
        stop
    }

    /// Carry out commands that were left for the next round.
    fn finish_graphics(&mut self) {
        if self.soc.gpu.behind() {
            self.soc.gpu_catch_up(false);
        }
    }

    fn run_on(&mut self, max: u64, breakpoints: &[u64]) -> Stop {
        let end = self.icount.saturating_add(max);
        let parallel = self.parallel && self.fast();
        if self.jit_stops != breakpoints {
            self.jit_stops = breakpoints.to_vec();
            if let Some(j) = &mut self.jit {
                j.clear();
            }
        }
        while self.icount < end && self.ticks < self.until {
            if let Some(what) = self.soc.smc.power() {
                return Stop::Power(what);
            }
            let Some(t) = self.pick() else {
                self.finish_graphics();
                if !self.idle() {
                    return Stop::AllSuspended;
                }
                continue;
            };
            let (first, insns) = std::mem::take(&mut self.ahead);
            if insns > 0 && self.cpus[first].running {
                self.finish_graphics();
                let start = self.icount;
                let stop = self.run_slice(first, insns.min(end - start), breakpoints);
                self.ahead = (first, insns.saturating_sub(self.icount - start));
                if let Some(stop) = stop {
                    return stop;
                }
                continue;
            }
            if parallel && self.can_run_parallel() {
                if let Some(stop) = self.round(end - self.icount, breakpoints) {
                    return stop;
                }
                continue;
            }
            self.finish_graphics();
            if let Some(stop) = self.run_slice(t, end - self.icount, breakpoints) {
                return stop;
            }
        }
        Stop::Limit
    }

    /// Whether recompiled code may run: tools that look at every
    /// instruction need the interpreter.
    fn fast(&self) -> bool {
        self.recompile && self.trace_len == 0 && self.calls_len == 0 && self.soc.watch.is_none()
    }

    /// Execute exactly one instruction on thread `t` (debuggers).
    pub fn step_thread(&mut self, t: usize) -> Result<(), Halt> {
        self.cur = t;
        let before = self.cpus[t].icount;
        self.cpus[t].step(&mut self.soc)?;
        self.icount += self.cpus[t].icount - before;
        self.after_step(t);
        self.advance_time(1);
        Ok(())
    }

    fn pick(&mut self) -> Option<usize> {
        for k in 0..THREADS {
            let t = (self.next + k) % THREADS;
            if self.cpus[t].running {
                self.next = (t + 1) % THREADS;
                return Some(t);
            }
        }
        None
    }

    fn run_slice(&mut self, t: usize, left: u64, breakpoints: &[u64]) -> Option<Stop> {
        self.cur = t;
        let (stopped, over) = std::mem::take(&mut self.stopped);
        let mut n = if stopped == t { over } else { 0 };
        let left = n + left;
        let q = QUANTUM.min(left);
        let others = self.running() > 1;
        let start = self.icount;
        let mut spun = false;
        // Finish an open lwarx/stwcx. sequence before switching away (a
        // few extra instructions), so the reservation can be dropped
        // safely at the switch: no other thread's store can land inside it.
        // A slice cut short by the caller's limit instead resumes with the
        // same thread and its reservation.
        let mut stop = None;
        let recompile = self.fast();
        if recompile {
            if start.abs_diff(self.stage_at) >= STAGE_EVERY {
                self.stage_at = start;
                self.note_stage(t);
            }
            if let Some(j) = &mut self.jit {
                j.poll(false);
            }
        }
        // Compiled code starts where straight-line code does.
        let mut inside = false;
        while n < q || (others && self.cpus[t].reservation.is_some() && n < left.min(q + 64)) {
            if !self.cpus[t].running {
                break;
            }
            let pc = self.cpus[t].pc;
            if breakpoints.contains(&pc) && self.bp_thread.is_none_or(|b| b == t) {
                stop = Some(Stop::Breakpoint(pc));
                break;
            }
            let mut stuck = false;
            if recompile
                && !inside
                && n < q
                && let Some(ran) = self.run_compiled(t, q - n)
            {
                n += ran.insns;
                self.icount += ran.insns;
                if let Some(h) = ran.halt {
                    stop = Some(Stop::Halt(h));
                    break;
                }
                self.after_step(t);
                if self.end_of_spin(t, others) {
                    spun = n < SPIN_SLICE;
                    break;
                }
                stuck = ran.bail || ran.insns == 0;
                if !stuck || n >= q || !self.cpus[t].running {
                    continue;
                }
            }
            let pc = self.cpus[t].pc;
            n += 1;
            if !self.hooks.is_empty() && hle::maybe_at(self, pc) && hle::fire(self, t, pc) {
                continue;
            }
            if (!recompile && self.icount & 0xFF == 0) || self.stages.is_empty() {
                self.note_stage(t);
            }
            let before = self.cpus[t].icount;
            let result = self.cpus[t].step(&mut self.soc);
            let w = self.cpus[t].insn;
            let ran = self.cpus[t].icount - before;
            if self.trace_len > 0 && (ran != 0 || result.is_err()) && !self.trace_skip.iter().any(|&(lo, hi)| pc >= lo && pc < hi) {
                if self.trace.len() == self.trace_len {
                    self.trace.pop_front();
                }
                self.trace.push_back((t as u8, pc, w));
            }
            if let Err(h) = result {
                stop = Some(Stop::Halt(h));
                break;
            }
            self.icount += ran;
            if self.calls_len > 0 && ran != 0 && is_call(w) {
                let c = &self.cpus[t];
                if self.calls.len() == self.calls_len {
                    self.calls.pop_front();
                }
                self.calls.push_back(Call {
                    thread: t as u8,
                    icount: self.icount,
                    site: pc,
                    target: c.pc,
                    args: [c.gpr[3], c.gpr[4], c.gpr[5]],
                });
            }
            if let Some((addr, data)) = self.soc.watch_hit.take() {
                self.watch_log.push((t as u8, self.icount, pc, addr, data));
            }
            self.after_step(t);
            if self.end_of_spin(t, others) {
                spun = n < SPIN_SLICE;
                break;
            }
            inside = !stuck && self.cpus[t].pc == pc.wrapping_add(4);
        }
        if self.cpus[t].reservation.is_some() && (stop.is_some() || n == left) {
            self.next = t;
        } else if others {
            self.cpus[t].reservation = None;
        }
        if let Some(Stop::Breakpoint(_)) = stop {
            (self.next, self.stopped) = (t, (t, n));
        }
        self.advance_time(self.icount - start);
        if stop.is_none() {
            self.note_spin(spun);
        }
        stop
    }

    /// Whether thread `t` asked to let others go on. Without any it only
    /// waits for time to pass, so some does.
    fn end_of_spin(&mut self, t: usize, others: bool) -> bool {
        let hint = std::mem::take(&mut self.cpus[t].yield_hint);
        if hint && !others {
            let ticks = self.next_deadline().min(LONE_SKIP);
            self.skipped_ticks += ticks;
            self.elapse(ticks);
        }
        hint && others
    }

    /// Run host code for what is at thread `t`'s pc, at most `limit`
    /// instructions. None if the interpreter has to go on there.
    fn run_compiled(&mut self, t: usize, limit: u64) -> Option<xe_jit::Ran> {
        if self.cpus[t].interrupt_due() {
            return None;
        }
        if !self.stages.iter().any(|s| s.1 == Stage::Hypervisor) {
            self.note_stage(t);
        }
        if self.jit.is_none() && !self.start_jit() {
            return None;
        }
        self.tend_jit();
        let c = &mut self.cpus[t];
        let pa = c.code_phys()?;
        let key = Key { ea: c.pc, at: self.soc.code_addr(pa)?, mode: Mode::of(c) };
        let jit = self.jit.as_ref().unwrap();
        match jit.find(c, key) {
            Found::Code(code) => {
                self.entered += 1;
                Some(jit.run(code, c, &mut self.soc, limit))
            }
            Found::None { hot } => {
                if hot {
                    self.request_code(key, pa);
                }
                None
            }
        }
    }

    fn start_jit(&mut self) -> bool {
        let threads = std::thread::available_parallelism().map_or(1, |n| n.get() / 2).clamp(1, 12);
        match Jit::new(threads, self.code_cache.as_deref()) {
            Ok(j) => self.jit = Some(j),
            Err(e) => {
                self.hle_log.push((self.icount, format!("no recompiler: {e}")));
                self.recompile = false;
            }
        }
        self.jit.is_some()
    }

    /// Have the code at `key` compiled, which is at `pa`.
    fn request_code(&mut self, key: Key, pa: u64) {
        if self.jit.as_ref().unwrap().requested(key) {
            return;
        }
        let page = soc::unalias(pa) & !0xFFF;
        let at = key.at as usize & !0xFFF;
        let memory = if at < self.soc.ram.len() { &self.soc.ram[at..] } else { &self.soc.sram[at - self.soc.ram.len()..] };
        let (memory, _) = memory.as_chunks::<4>();
        let words = std::array::from_fn(|i| memory.get(i).map_or(0, |w| u32::from_be_bytes(*w)));
        let (hooks, stops) = (&self.hooks, &self.jit_stops);
        let jit = self.jit.as_mut().unwrap();
        let start = key.ea & !0xFFF;
        let interpret = |i: usize| {
            let at = 4 * i as u64;
            hooks.iter().any(|h| h.phys == page + at) || stops.contains(&(start + at))
        };
        let Some(lines) = jit.request(key, &words, interpret) else { return };
        if self.soc.code.add(key.at, lines) {
            // Stores to the page have to be seen from now on.
            for f in self.cpus.iter_mut().flat_map(|c| c.fast.iter_mut()) {
                f.write = 0;
            }
        }
    }

    /// Take code and pointers to memory away from the recompiler that are
    /// no longer good.
    fn tend_jit(&mut self) {
        let jit = self.jit.as_mut().unwrap();
        let now = (self.soc.code.epoch, self.hooks.len());
        if self.jit_for != now {
            self.jit_for = now;
            jit.clear();
            self.soc.code.clear();
            self.cpus.iter_mut().for_each(Thread::erat_d_flush);
        }
        while let Some(line) = self.soc.code.stale.pop() {
            jit.invalidate(line);
        }
        jit.settle();
        let claims = self.soc.gpu.renderer.claimed();
        if claims != Claims::default() {
            let revoke = |f: &mut Fast| {
                let host = (f.read | f.write) & !0xFFF;
                match self.soc.claim(host.wrapping_add(f.add)) {
                    0 => {}
                    1 => f.write = 0,
                    _ => *f = Default::default(),
                }
            };
            let mut all = claims.reads;
            for held in claims.pages.iter().map(|&p| self.soc.gpu.renderer.pages().unwrap().slots().release(p as usize)) {
                match held {
                    Held::No => {}
                    Held::In(slot) => self.cpus.iter_mut().for_each(|c| revoke(&mut c.fast[slot])),
                    Held::Anywhere => all = true,
                }
            }
            if all {
                self.cpus.iter_mut().flat_map(|c| c.fast.iter_mut()).for_each(revoke);
            }
        }
    }

    /// Idle fast-forward: when every running thread spends a whole round
    /// in short spin-wait slices (idle loops, time base delays), nothing
    /// can change until time passes, so skip ahead to the next clock tick.
    fn note_spin(&mut self, spun: bool) {
        self.round_slices += 1;
        if spun {
            self.spin_slices += 1;
        }
        let n = self.running();
        if self.round_slices < n.max(1) {
            return;
        }
        let all = self.spin_slices >= self.round_slices;
        self.round_slices = 0;
        self.spin_slices = 0;
        if all {
            self.skip_ahead();
        }
    }

    /// Nothing can change until time passes, so let it.
    fn skip_ahead(&mut self) {
        let mut ticks = self.next_deadline();
        if !self.soc.clock_enabled() {
            ticks = ticks.min(SPIN_SKIP);
        }
        self.skipped_ticks += ticks;
        self.elapse(ticks);
    }

    /// Ticks until time next changes something: the clock interrupt, a
    /// decrementer reaching zero, or a parked GPU's next poll.
    fn next_deadline(&self) -> u64 {
        let running = self.cpus.iter().filter(|c| c.running).map(|c| c.sprs[spr::DEC as usize] as u32 as i32);
        running.filter(|&d| d >= 0).map(|d| d as u64 + 1).fold(self.next_outside_deadline(), u64::min)
    }

    /// The same without the decrementers of running threads.
    fn next_outside_deadline(&self) -> u64 {
        let mut soonest = u64::MAX;
        if self.soc.clock_enabled() {
            soonest = CLOCK_PERIOD.saturating_sub(self.clock_acc).max(1);
        }
        if self.soc.gpu.stalled {
            soonest = soonest.min(GPU_POLL.saturating_sub(self.gpu_acc).max(1));
        }
        if let Some(n) = self.soc.gpu.next_display_event() {
            soonest = soonest.min(n);
        }
        for n in [self.soc.usb.next_event(), self.soc.audio.next_event()].into_iter().flatten() {
            soonest = soonest.min(n);
        }
        if let Some(n) = self.soc.sata_next_event() {
            soonest = soonest.min(n);
        }
        for t in 0..THREADS {
            let dec = self.cpus[t].sprs[spr::DEC as usize] as u32 as i32;
            if dec >= 0 && !self.cpus[t].running && self.wakes_on_dec(t) {
                soonest = soonest.min(dec as u64 + 1);
            }
        }
        soonest
    }

    /// Let `ticks` of machine time pass, delivering whatever comes due.
    fn elapse(&mut self, ticks: u64) {
        self.cpus.iter_mut().for_each(|c| c.tick(ticks));
        self.elapse_outside(ticks, ticks);
    }

    /// The same for everything but the threads' own clocks. For the drives
    /// `drives` ticks pass.
    fn elapse_outside(&mut self, ticks: u64, drives: u64) {
        self.ticks += ticks;
        (0..THREADS).for_each(|t| self.check_dec_wake(t));
        self.clock(ticks);
        self.soc.display_tick(ticks);
        self.soc.usb_tick(ticks);
        self.soc.audio_tick(ticks);
        self.soc.sata_tick(drives);
        self.gpu_acc += ticks;
        if self.gpu_acc >= GPU_POLL {
            self.gpu_acc = 0;
            self.soc.gpu_poll();
        }
        if self.soc.iic.dirty {
            self.sync_irq_lines();
        }
    }

    /// Apply the cross-thread side effects of the instruction thread `t`
    /// just ran.
    fn after_step(&mut self, t: usize) {
        if let Some(ev) = self.cpus[t].event.take() {
            self.apply_event(t, ev);
        }
        if self.soc.iic.dirty {
            self.sync_irq_lines();
        }
    }

    fn apply_event(&mut self, t: usize, ev: Event) {
        let sib = t ^ 1;
        match ev {
            Event::Ctrl(v) => {
                let (own_bit, sib_bit) = if t & 1 == 0 { (ctrl::TE0, ctrl::TE1) } else { (ctrl::TE1, ctrl::TE0) };
                if v & sib_bit != 0 && !self.cpus[sib].running {
                    // HRMOR is per core: the woken thread sees its sibling's.
                    let hrmor = self.cpus[t].sprs[spr::HRMOR as usize];
                    self.cpus[sib].sprs[spr::HRMOR as usize] = hrmor;
                    self.cpus[sib].wake();
                    self.thread_log.push((self.icount, format!("thread {t} enabled thread {sib} (CTRL)")));
                }
                if v & own_bit == 0 {
                    self.cpus[t].running = false;
                    self.thread_log.push((self.icount, format!("thread {t} suspended itself")));
                    // An interrupt already pending wakes it straight back up.
                    self.soc.iic.dirty = true;
                }
                self.update_ctrl(t / 2);
            }
            Event::Tscr(v) => self.cpus[sib].sprs[spr::TSCR as usize] = v,
            Event::TimeBase(_) => {
                // Time may have passed since it was written.
                let tb = self.cpus[t].tb;
                for c in self.cpus.iter_mut() {
                    c.tb = tb;
                }
            }
            Event::Tlbie(rb) => {
                for (i, c) in self.cpus.iter_mut().enumerate() {
                    if i != t {
                        c.tlb_invalidate(rb);
                    }
                }
            }
            Event::Tlbiel(rb) => self.cpus[sib].tlb_invalidate(rb),
        }
    }

    /// Refresh the CTRL value both threads of `core` read back.
    fn update_ctrl(&mut self, core: usize) {
        let (a, b) = (2 * core, 2 * core + 1);
        let te = if self.cpus[a].running { ctrl::TE0 } else { 0 } | if self.cpus[b].running { ctrl::TE1 } else { 0 };
        self.cpus[a].sprs[spr::CTRLWR as usize] = te | ctrl::CT0 | ctrl::RUN;
        self.cpus[b].sprs[spr::CTRLWR as usize] = te | ctrl::CT1 | ctrl::RUN;
    }

    /// Copy the interrupt controller's lines to the threads, waking
    /// suspended threads that allow it.
    fn sync_irq_lines(&mut self) {
        self.soc.iic.dirty = false;
        let hrmor0 = self.cpus[0].sprs[spr::HRMOR as usize];
        for t in 0..THREADS {
            let line = self.soc.iic.line(t);
            let c = &mut self.cpus[t];
            if line {
                c.irq |= irq::EXTERNAL;
            } else {
                c.irq &= !irq::EXTERNAL;
            }
            if line && !c.running && c.sprs[spr::TSCR as usize] & tscr::WEXT != 0 {
                if c.icount == 0 {
                    // First start of a parked thread. The hypervisor runs
                    // it at the same HRMOR as thread 0 (its addresses only
                    // work in the protected DRAM view). How the real chip
                    // gets there is not known; assumed set during boot.
                    c.sprs[spr::HRMOR as usize] = hrmor0;
                }
                c.wake();
                self.thread_log.push((self.icount, format!("thread {t} woken by an external interrupt")));
                self.update_ctrl(t / 2);
            }
        }
    }

    /// Advance every thread's clock for `ran` instructions of machine work.
    fn advance_time(&mut self, ran: u64) {
        let n = self.running().max(1) as u64;
        self.time_acc += ran;
        let per_tick = n * INSNS_PER_TICK;
        let ticks = self.time_acc / per_tick;
        self.time_acc %= per_tick;
        if ticks != 0 {
            self.elapse(ticks);
        }
    }

    /// The 1 ms clock: a bridge interrupt while the kernel has it armed.
    fn clock(&mut self, ticks: u64) {
        if !self.soc.clock_enabled() {
            self.clock_acc = 0;
            return;
        }
        self.clock_acc += ticks;
        if self.clock_acc >= CLOCK_PERIOD {
            self.clock_acc %= CLOCK_PERIOD;
            if self.soc.bridge_irq(CLOCK_IRQ) {
                self.clock_ticks += 1;
            }
        }
    }

    fn wakes_on_dec(&self, t: usize) -> bool {
        let wdec = if t & 1 == 0 { tscr::WDEC0 } else { tscr::WDEC1 };
        self.cpus[t].sprs[spr::TSCR as usize] & wdec != 0
    }

    fn check_dec_wake(&mut self, t: usize) {
        let c = &self.cpus[t];
        if !c.running && c.irq & irq::DECREMENTER != 0 && self.wakes_on_dec(t) {
            self.cpus[t].wake();
            self.thread_log.push((self.icount, format!("thread {t} woken by its decrementer")));
            self.update_ctrl(t / 2);
        }
    }

    /// Every thread is suspended: skip time ahead to whatever can wake one.
    /// False if nothing does.
    fn idle(&mut self) -> bool {
        for t in 0..THREADS {
            self.check_dec_wake(t);
        }
        if self.running() > 0 {
            return true;
        }
        // The clock recurs, so if its next interrupt wakes nobody (masked
        // or unrouted) no later one will; after that only decrementers and
        // a parked GPU are worth waiting for.
        let clock = self.soc.clock_enabled().then(|| CLOCK_PERIOD.saturating_sub(self.clock_acc).max(1));
        let gpu = self.soc.gpu.stalled.then_some(GPU_POLL);
        let display = self.soc.gpu.next_display_event();
        let dec = (0..THREADS)
            .filter(|&t| self.wakes_on_dec(t))
            .map(|t| self.cpus[t].sprs[spr::DEC as usize] as u32 as i32)
            .filter(|&d| d >= 0)
            .map(|d| d as u64 + 1)
            .min();
        let mut waits: Vec<u64> =
            [clock, gpu, display, self.soc.usb.next_event(), self.soc.audio.next_event(), self.soc.sata_next_event(), dec]
                .into_iter()
                .flatten()
                .collect();
        waits.sort();
        let mut gone = 0;
        for w in waits {
            self.elapse(w - gone);
            gone = w;
            if self.running() > 0 {
                return true;
            }
        }
        // A drive whose answer is late interrupts at some later event.
        self.soc.hdd.waits_for_host() || self.soc.dvd.waits_for_host()
    }

    pub fn note_stage(&mut self, t: usize) {
        let mut st = Stage::of(self.cpus[t].pc, self.ifetch_phys(t, self.cpus[t].pc), self.cpus[t].msr);
        // CB_A starts low in SRAM and relocates itself to +0xC000; low
        // SRAM only means CB_B once CB_A has run from there.
        if st == Stage::CbA {
            self.cba_relocated = true;
        } else if st == Stage::CbBSram && !self.cba_relocated {
            st = Stage::CbA;
        }
        self.stage = st;
        // Kernel and hypervisor trade places constantly (TLB misses,
        // system calls), so only the first arrival at each stage is kept.
        if !self.stages.iter().any(|s| s.1 == st) {
            self.stages.push((self.icount, st));
            if st == Stage::Cd {
                hle::trust_cd_signature_checks(self);
            }
            if st == Stage::Hypervisor {
                hle::trust_hv_signature_checks(self);
            }
            if st == Stage::Kernel && self.soc.hdd.unit.image.is_some() {
                hle::trust_own_disk(self);
            }
            if st == Stage::Kernel {
                hle::start_downloads(self);
            }
        }
    }

    pub fn save_file(&mut self, path: &std::path::Path) -> std::io::Result<()> {
        self.settle();
        state_file::save(path, state_file::Kind::Nand, |w| self.save(w))
    }

    /// Get ready to be saved. Forgets the cached translations, which changes
    /// nothing but makes equal machines equal files.
    pub fn settle(&mut self) {
        self.finish_graphics();
        for c in &mut self.cpus {
            c.mmu_changed();
            c.insn = 0;
        }
        self.soc.hdd.settle();
        self.soc.dvd.settle();
        self.soc.sync();
    }

    /// Resume from a saved state. On an error the machine is part old and
    /// part new, so it must not be run.
    pub fn load_file(&mut self, path: &std::path::Path) -> std::io::Result<()> {
        state_file::load(path, state_file::Kind::Nand, |r| self.resume(r))
    }

    /// The same from what a file has of the machine.
    pub fn resume(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        self.finish_graphics();
        self.load(r)?;
        // Whether others wrote there since is not in the file.
        self.cpus.iter_mut().for_each(|c| c.reservation = None);
        // Nor is how far it was with reading from its screen. It asks again.
        self.soc.smc.screen = Default::default();
        Ok(())
    }

    /// The physical address of an instruction fetch on thread `t`.
    pub fn ifetch_phys(&self, t: usize, pc: u64) -> u64 {
        self.cpus[t].fetch_phys(pc).unwrap_or(pc & 0x0FFF_FFFF_FFFF_FFFF)
    }

    pub fn trace_dump(&self) -> String {
        self.trace.iter().map(|&(t, pc, w)| format!("  t{t} {pc:016x}: {w:08x}  {}\n", xe_cpu::disasm::disasm(pc, w))).collect()
    }
}

/// Stand in for the CPU boot ROM (1BL): put the decrypted first bootloader
/// in SRAM and start it the way the ROM would.
///
/// The real ROM also verifies CB's signature; this harness trusts the
/// user's own dump instead.
///
/// Observed contract (from CB_A 13181 on a Corona): CB is entered with r31
/// holding the NAND offset of the loader that follows it (CB's own offset
/// plus its size). CB checks it is 16-byte aligned and inside the flash.
/// The ROM also replaces the salt at header+0x10 with the derived RC4 key:
/// CB reads its own key from there to derive the next loader's key.
pub fn hle_1bl(m: &mut Machine, cb_decrypted: &[u8], cb_key: &[u8; 16], entry: u32, next_offset: u64) -> Result<(), String> {
    if cb_decrypted.len() > soc::phys::SRAM_SIZE as usize {
        return Err(format!("CB is {:#x} bytes, larger than SRAM", cb_decrypted.len()));
    }
    m.soc.sram[..cb_decrypted.len()].copy_from_slice(cb_decrypted);
    m.soc.sram[0x10..0x20].copy_from_slice(cb_key);
    // Registers r27-r30 come from the header pad at SRAM+0x20.
    let mut pad = [0u64; 4];
    for (i, p) in pad.iter_mut().enumerate() {
        *p = u64::from_be_bytes(m.soc.sram[0x20 + 8 * i..0x28 + 8 * i].try_into().unwrap());
    }
    let t = &mut m.cpus[0];
    // The ROM enters CB in hypervisor real mode with HRMOR at the SoC base,
    // at EA 0x0200_0000 + entry. EA | HRMOR = 0x200_0200_xxxx, where SRAM
    // is also visible (see phys::SRAM_ALIAS). CB_B later switches to its
    // cache-as-RAM copy the same way: HRMOR = 0x17A_0300_0000, EA
    // 0x0300_xxxx. Data accesses use absolute 0x8000_02xx... EAs.
    t.sprs[xe_cpu::spr::HRMOR as usize] = 0x200_0000_0000;
    t.msr = msr::SF | msr::HV | msr::ME;
    t.context_sync();
    t.pc = CB_WINDOW + (entry as u64 & 0xFFFF);
    t.gpr[27..31].copy_from_slice(&pad);
    t.gpr[31] = next_offset;
    Ok(())
}

/// Fill the parts of the boot ROM that later stages read.
///
/// CB_B reads a 32-bit offset at ROM+0xFC pointing at a data table, then
/// copies from that table into its boot-info block at SRAM+0xFD00:
/// - table+0x000, 0x110 bytes: the ROM's RSA-2048 public key structure.
///   Only filled when the user supplies it (`rom_pubkey`); otherwise
///   zero, and [`hle::trust_cd_signature_checks`] stands in for the checks
///   CD makes with it.
/// - table+0x148, 16 bytes: the ROM's key (the 1BL key).
/// - table+0x158, 5 halfwords: not identified yet; zero.
pub fn hle_rom(soc: &mut Soc, onebl_key: &[u8; 16], pubkey: Option<&[u8]>) {
    const TABLE: usize = ROM_TABLE_OFFSET as usize;
    soc.rom[0xFC..0x100].copy_from_slice(&ROM_TABLE_OFFSET.to_be_bytes());
    if let Some(k) = pubkey {
        soc.rom[TABLE..TABLE + k.len()].copy_from_slice(k);
    }
    soc.rom[TABLE + 0x148..TABLE + 0x158].copy_from_slice(onebl_key);
}

/// Where the synthetic ROM keeps its data table (must be 8-aligned and at
/// most 0x5E98, which CB_B checks).
pub const ROM_TABLE_OFFSET: u32 = 0x4000;

/// Effective address where the boot ROM (and each CB stage) maps SRAM for
/// the next stage's code.
pub const CB_WINDOW: u64 = 0x0200_0000;

/// Names for POST codes seen so far (from community reverse engineering of
/// the boot ROM and CB_A; meanings for later stages get added as observed).
pub fn post_name(code: u8) -> &'static str {
    match code {
        0x10 => "1BL entered",
        0xD0 => "CB_A entered",
        0xD1 => "CB_A: copy fuses",
        0xD2 => "CB_A: verify CB_B offset",
        0xD3 => "CB_A: copy CB_B header",
        0xD4 => "CB_A: verify CB_B header",
        0xD5 => "CB_A: copy CB_B",
        0xD6 => "CB_A: derive CB_B key",
        0xD7 => "CB_A: init RC4",
        0xD8 => "CB_A: decrypt CB_B",
        0xD9 => "CB_A: hash CB_B",
        0xDA => "CB_A: verify CB_B hash",
        0xDB => "CB_A: jump to CB_B",
        0xF0..=0xF3 => "CB_A panic",
        _ => "",
    }
}

// Stages are skipped on purpose: the first hypervisor entry after a load is
// noted again, which puts its hooks back.
xe_state::state!(Machine {
    cpus, cur, icount, soc, cba_relocated, hle_log, thread_log, next, stopped, ahead, time_acc, clock_acc, gpu_acc, clock_ticks, spin_slices,
    round_slices, skipped_ticks,
} skip { trace, trace_len, stages, stage, hooks, trace_skip, calls, calls_len, watch_log, bp_thread, recompile, code_cache, parallel, in_parallel, real_time, pace, entered, jit, jit_for, jit_stops, stage_at, ticks, until, load });
