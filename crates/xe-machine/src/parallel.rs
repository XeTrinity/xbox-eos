//! Running the CPU threads at the same time, each on a host thread.
//!
//! Time goes in rounds of at most [`ROUND`] instructions a thread. During a
//! round the threads share memory directly and take turns at the devices.
//! Whatever reaches into other threads waits for the end of the round, when
//! none of them runs: thread starts, TLB invalidations, interrupts, changed
//! code and the passing of time. A thread that did such a thing itself stops
//! there, so that others never see it go on without its effect.
//!
//! A tlbiel need not wait that long, since it reaches one other thread only.
//! If that one may have such an entry, it drops it between two of its own
//! instructions, and the thread with the tlbiel does nothing until it has. If
//! that takes too long, it stops as above. The kernel flushes page by page on
//! all threads at once, thousands in a row, mostly pages that none has loaded.
//!
//! The graphics processor has a host thread of its own in a round. It takes in
//! commands up to the first whose effects a CPU thread could notice, such as
//! a fence; those wait for the end of the round as well.
//!
//! With [`Machine::real_time`] a round has no fixed length. Time passes in it as
//! it does for the host, each thread moves its own clock along and looks at its
//! interrupt line, and nobody waits because others have more to do. It ends
//! where something has to be done that needs all of them to stop, or when a
//! device is due. Each thread needs a host thread of its own for that.
//!
//! A thread at a breakpoint ends its round. [`Machine::run`] returns before the
//! next one, so all of them stand still while the caller looks at it.
//!
//! What the host happens to do decides who gets to memory first, so unlike
//! the scheduler in `Machine::run_slice` this does not repeat exactly.
//!
//! Memory needs no lock where nothing watches the page. The recompiler only
//! lays claim to pages between rounds. The graphics card also does during one,
//! and at its end looks again whether what it copied has changed.
//!
//! Tradeoff: a stwcx. succeeds although others have changed the line with
//! plain stores, if the value it replaces is back to what lwarx saw. Other
//! stwcx. are noticed.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use xe_cpu::{Bus, BusFault, Event, Halt, Thread, TlbIndex, irq};
use xe_gpu::host::{Pages, Slots};
use xe_jit::{Found, Jit, Key, Mode};
use xe_probe::Track;

use crate::hle::Hook;
use crate::pool::Pool;
use crate::soc::{self, Soc, phys};
use crate::{INSNS_PER_TICK, Machine, SPIN_SLICE, STAGE_EVERY, Stage, Stop, THREADS};

/// Longer rounds cost less, but interrupts and graphics commands wait for
/// them. This is about 20 microseconds of the console's time.
const ROUND: u64 = 16384;
/// How often a thread looks again at what it spins on before it leaves that
/// for the next round.
const SPINS: u32 = 64;
/// How often to try to get at the devices before sleeping.
const PATIENCE: u32 = 20_000;
/// How often to look whether the other thread of the core has done a tlbiel
/// before leaving that to the end of the round. A few microseconds, which is
/// what another round costs.
const FLUSH_PATIENCE: u32 = 200;
/// The same in real time, where the other one looks soon.
const FREE_FLUSH_PATIENCE: u32 = 20_000;
const MARKS: usize = 1 << 12;
/// Instructions a thread runs in real time before it looks at the clock and at
/// what the others want of it. All wait this long when one needs them to stop.
const CHUNK: u64 = 8192;
/// The same if they already have to stop when it starts.
const STEP: u64 = 256;
/// Longest round in real time, in ticks: 1 ms.
const LONGEST: u64 = 50_000;

/// What rounds have cost, in nanoseconds of the host. Whoever wants to know
/// takes it from [`Machine::load`].
#[derive(Clone, Copy, Default, Debug)]
pub struct Load {
    /// Each thread at work, without what it spent waiting in a loop.
    pub busy: [u64; THREADS],
    /// All threads together waiting for others to be done with the devices.
    pub devices: u64,
    /// Carrying out graphics commands.
    pub commands: u64,
    /// While no thread ran, because something needed all of them to stop.
    pub stopped: u64,
}

fn nanos(d: Duration) -> u64 {
    d.as_nanos() as u64
}

fn note(track: Track, what: &'static str, began: Instant) -> Duration {
    let now = Instant::now();
    xe_probe::record(track, what, began, now);
    now - began
}

/// The same for what needed all threads to stop. That is worth a note only
/// where it takes much longer than usual.
fn stopped(began: Instant) -> u64 {
    let now = Instant::now();
    if now - began > Duration::from_micros(50) {
        xe_probe::record(Track::Console, "Stops all threads", began, now);
    }
    nanos(now - began)
}

/// What only running in parallel needs.
pub(crate) struct Parallel {
    pool: Pool,
    /// Per cache line, by a hash: changes with every stwcx. to it. Odd while
    /// one is going on. Never 0, the mark of reservations from elsewhere.
    marks: Vec<AtomicU64>,
    /// Threads that did nothing but spin when they last ran.
    spinning: [bool; THREADS],
    waits: [Waits; THREADS],
    flushes: [Flushes; THREADS],
    /// What each thread has in its TLB.
    tlbs: [Arc<TlbIndex>; THREADS],
}

/// TLB entries that a thread has to drop for the other one of its core.
#[derive(Default)]
struct Flushes {
    /// There are some. Only changes under the lock.
    any: AtomicBool,
    asked: Mutex<Asked>,
}

#[derive(Default)]
struct Asked {
    /// The thread is doing its part of the round. Otherwise it drops the
    /// entries before it does anything else.
    running: bool,
    /// The RB of each tlbiel.
    rbs: Vec<u64>,
}

impl Flushes {
    /// Ask for a flush. True if the thread has to be waited for.
    fn ask(&self, rb: u64) -> bool {
        let mut a = self.asked.lock().unwrap();
        a.rbs.push(rb);
        self.any.store(true, Relaxed);
        a.running
    }

    /// Do what was asked of `t`, which this is about.
    fn answer(&self, t: &mut Thread) {
        if self.any.load(Relaxed) {
            self.carry_out(&mut self.asked.lock().unwrap(), t);
        }
    }

    /// The same where `t` begins or ends its part of a round.
    fn set_running(&self, t: &mut Thread, on: bool) {
        let mut a = self.asked.lock().unwrap();
        self.carry_out(&mut a, t);
        a.running = on;
    }

    fn carry_out(&self, a: &mut Asked, t: &mut Thread) {
        a.rbs.drain(..).for_each(|rb| t.tlb_invalidate(rb));
        // Whoever waits for this must also see what `t` stored before.
        self.any.store(false, Release);
    }
}

/// What a thread's registers were when it last stopped to spin.
///
/// Threads that answer each other quickly also do little but spin in every
/// round. Only one whose registers come back to what they were is waiting.
#[derive(Clone, Default)]
struct Waits {
    /// With the time base then. Some loops have a few places to stop at.
    seen: [(u64, [u64; 32]); 4],
    next: usize,
}

impl Waits {
    /// Whether `t` has been here before. If it waits for a time, that may
    /// have passed.
    fn again(&mut self, t: &Thread) -> bool {
        let timed = t.gpr.iter().any(|&r| r as u32 == t.tb as u32);
        let again = self.seen.iter().any(|(tb, gpr)| {
            let passed = t.tb.wrapping_sub(*tb) as u32;
            t.gpr.iter().zip(gpr).all(|(new, old)| {
                let d = new.wrapping_sub(*old) as u32;
                new == old || timed && (d == passed || d == passed.wrapping_neg())
            })
        });
        self.seen[self.next] = (t.tb, t.gpr);
        self.next = (self.next + 1) % self.seen.len();
        again
    }
}

impl Parallel {
    fn new() -> std::io::Result<Parallel> {
        let hosts = std::thread::available_parallelism().map_or(1, |n| n.get());
        Ok(Parallel {
            pool: Pool::new(hosts.min(THREADS + 1) - 1)?,
            marks: (0..MARKS).map(|_| AtomicU64::new(2)).collect(),
            spinning: [false; THREADS],
            waits: Default::default(),
            flushes: Default::default(),
            tlbs: Default::default(),
        })
    }
}

struct Free {
    /// When it began, for the console.
    from: Instant,
    length: u64,
    stop: AtomicBool,
    lines: [AtomicBool; THREADS],
    running: [bool; THREADS],
    /// Threads that do not just wait for something.
    awake: AtomicUsize,
    /// The graphics processor works beside them.
    drawing: AtomicBool,
    /// When a drive was given something to do that is done before this ends.
    asked: AtomicU64,
}

impl Free {
    fn stop(&self) {
        self.stop.store(true, Release);
    }

    fn now(&self) -> u64 {
        (Instant::now().saturating_duration_since(self.from).as_nanos() as u64 / 20).min(self.length)
    }

    /// Someone has used a device. Let everyone know what came of it.
    fn used(&self, d: &Soc) {
        for t in 0..THREADS {
            let line = d.iic.line(t);
            let before = self.lines[t].swap(line, Relaxed);
            // Only the machine can wake a suspended thread.
            if line && !before && !self.running[t] {
                self.stop();
            }
        }
        if d.sata_next_event().is_some_and(|n| n < self.length) {
            let _ = self.asked.compare_exchange(0, self.now(), Relaxed, Relaxed);
            self.stop();
        }
        // While it draws, that is the first thing to happen afterwards.
        if d.gpu.kicked() && !self.drawing.load(Relaxed) {
            self.stop();
        }
    }
}

struct Round<'a> {
    devices: Mutex<&'a mut Soc>,
    ram: usize,
    marks: &'a [AtomicU64],
    flushes: &'a [Flushes; THREADS],
    tlbs: &'a [Arc<TlbIndex>; THREADS],
    /// What the graphics card has, by page.
    card: Option<Arc<[AtomicU8]>>,
    slots: Option<Arc<Slots>>,
    /// Lines that recompiled code came from, by page.
    code: Arc<[AtomicU32]>,
    jit: &'a Jit,
    hooks: &'a [Hook],
    breakpoints: &'a [u64],
    /// The only thread they are for, if there is one.
    bp_thread: Option<usize>,
    /// Threads on host threads that have not started to spin.
    busy: AtomicUsize,
    /// Threads on host threads that are not done.
    left: AtomicUsize,
    /// Threads that want the devices while the graphics processor has them.
    waiting: AtomicUsize,
    waited: AtomicU64,
    commands: AtomicU64,
    free: Option<Free>,
}

/// A thread's way to memory and devices during a round.
struct Port<'r, 'a> {
    round: &'r Round<'a>,
    id: usize,
    /// The thread's interrupt line.
    line: bool,
    /// Recompiled code has been overwritten.
    stale: bool,
    /// The thread has interrupted several others at once.
    called: bool,
    attention: bool,
    /// Ticks of this round the thread's clock has been moved along.
    ticked: u64,
}

impl<'a> Round<'a> {
    fn stops_at(&self, id: usize, pc: u64) -> bool {
        self.breakpoints.contains(&pc) && self.bp_thread.is_none_or(|b| b == id)
    }

    fn devices(&self) -> MutexGuard<'_, &'a mut Soc> {
        if let Ok(d) = self.devices.try_lock() {
            return d;
        }
        // Everyone has them for a few microseconds at most, which is less
        // than it takes to fall asleep.
        self.waiting.fetch_add(1, SeqCst);
        let began = Instant::now();
        let d = (0..PATIENCE)
            .find_map(|_| {
                std::hint::spin_loop();
                self.devices.try_lock().ok()
            })
            .unwrap_or_else(|| self.devices.lock().unwrap());
        self.waiting.fetch_sub(1, SeqCst);
        self.waited.fetch_add(nanos(began.elapsed()), Relaxed);
        d
    }

    /// Carry out graphics commands while the threads run. In real time, have
    /// them stop when none are left that can be carried out beside them.
    fn graphics(&self) {
        let began = Instant::now();
        self.graphics_beside();
        self.commands.fetch_add(nanos(note(Track::Commands, "Runs commands", began)), Relaxed);
        if let Some(f) = &self.free {
            f.drawing.store(false, Relaxed);
            f.stop();
        }
    }

    fn graphics_beside(&self) {
        loop {
            {
                let mut d = self.devices();
                let d = &mut **d;
                loop {
                    if !d.gpu.step_beside(&mut d.ram) || self.left.load(Relaxed) == 0 {
                        return;
                    }
                    if self.waiting.load(Relaxed) != 0 {
                        break;
                    }
                }
            }
            while self.waiting.load(Relaxed) != 0 {
                std::hint::spin_loop();
            }
        }
    }
}

impl<'r, 'a> Port<'r, 'a> {
    fn devices(&self) -> MutexGuard<'r, &'a mut Soc> {
        self.round.devices()
    }

    fn ram(&self, addr: u64, len: usize) -> Option<usize> {
        let at = soc::unalias(addr);
        (at + len as u64 <= phys::RAM_SIZE).then_some(at as usize)
    }

    /// Whether `len` bytes at `at`, inside one page, concern nobody else.
    #[inline]
    fn open(&self, at: usize, len: usize, write: bool) -> bool {
        let card = self.round.card.as_ref().is_none_or(|c| Pages::open(c[at >> 12].load(Acquire), write));
        card && (!write || {
            let lines = self.round.code[at >> 12].load(Relaxed);
            lines == 0 || len <= 128 && (lines >> ((at & 0xFFF) >> 7) | lines >> ((at + len - 1 & 0xFFF) >> 7)) & 1 == 0
        })
    }

    /// Tell the recompiler about a store to a page it has code from.
    fn written(&mut self, at: usize, len: usize) {
        let mut d = self.devices();
        d.code.written(at as u32, len);
        let stale = !d.code.stale.is_empty();
        drop(d);
        self.note(self.line, stale);
    }

    fn mark(&self, addr: u64) -> &'r AtomicU64 {
        &self.round.marks[(addr >> 7) as usize & (MARKS - 1)]
    }

    fn note(&mut self, line: bool, stale: bool) {
        self.attention |= line != self.line || stale;
        self.line = line;
        self.stale |= stale;
    }
}

/// The largest piece at `at` that memory hands over in one go.
fn piece(at: usize, left: usize) -> usize {
    (1 << at.trailing_zeros().min(3)).min(1 << left.ilog2())
}

impl Bus for Port<'_, '_> {
    fn read(&mut self, addr: u64, buf: &mut [u8]) -> Result<(), BusFault> {
        let Some(at) = self.ram(addr, buf.len()) else {
            let mut d = self.devices();
            d.gpu.display.ahead = self.round.free.as_ref().map_or(0, Free::now);
            let r = d.read(addr, buf);
            d.gpu.display.ahead = 0;
            self.round.free.iter().for_each(|f| f.used(&d));
            let (line, stale) = (d.iic.line(self.id), !d.code.stale.is_empty());
            drop(d);
            self.note(line, stale);
            return r;
        };
        if !self.open(at, buf.len(), false) {
            self.devices().before_access(at, buf.len(), false);
        }
        let mut n = 0;
        while n < buf.len() {
            let p = self.round.ram + at + n;
            let size = piece(p, buf.len() - n);
            // SAFETY: in RAM and aligned. Everyone who may write there now
            // does so in pieces the host keeps whole.
            unsafe {
                match size {
                    8 => buf[n..n + 8].copy_from_slice(&AtomicU64::from_ptr(p as _).load(Relaxed).to_ne_bytes()),
                    4 => buf[n..n + 4].copy_from_slice(&AtomicU32::from_ptr(p as _).load(Relaxed).to_ne_bytes()),
                    2 => buf[n..n + 2].copy_from_slice(&AtomicU16::from_ptr(p as _).load(Relaxed).to_ne_bytes()),
                    _ => buf[n] = (p as *const u8).read_volatile(),
                }
            }
            n += size;
        }
        Ok(())
    }

    fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), BusFault> {
        let Some(at) = self.ram(addr, data.len()) else {
            let mut d = self.devices();
            let before = d.iic.raised_count;
            let r = d.write(addr, data);
            self.round.free.iter().for_each(|f| f.used(&d));
            let (line, stale) = (d.iic.line(self.id), !d.code.stale.is_empty());
            let called = d.iic.raised_count > before + 1;
            drop(d);
            self.called |= called;
            self.attention |= called;
            self.note(line, stale);
            return r;
        };
        let watched = !self.open(at, data.len(), true);
        if watched {
            self.devices().before_access(at, data.len(), true);
        }
        let mut n = 0;
        while n < data.len() {
            let p = self.round.ram + at + n;
            let size = piece(p, data.len() - n);
            // SAFETY: as in `read`.
            unsafe {
                match size {
                    8 => AtomicU64::from_ptr(p as _).store(u64::from_ne_bytes(data[n..n + 8].try_into().unwrap()), Relaxed),
                    4 => AtomicU32::from_ptr(p as _).store(u32::from_ne_bytes(data[n..n + 4].try_into().unwrap()), Relaxed),
                    2 => AtomicU16::from_ptr(p as _).store(u16::from_ne_bytes(data[n..n + 2].try_into().unwrap()), Relaxed),
                    _ => (p as *mut u8).write_volatile(data[n]),
                }
            }
            n += size;
        }
        if watched {
            self.written(at, data.len());
        }
        Ok(())
    }

    fn ram_page(&mut self, addr: u64, write: bool, slot: usize) -> Option<(*mut u8, bool)> {
        match self.ram(addr & !0xFFF, 0x1000) {
            Some(at) if self.open(at, 0x1000, write) => {
                let writable = write || self.open(at, 0x1000, true);
                if writable && let Some(s) = &self.round.slots {
                    s.hold(at >> 12, slot);
                }
                Some(((self.round.ram + at) as *mut u8, writable))
            }
            _ => self.devices().ram_page(addr, write, slot),
        }
    }

    fn code_addr(&self, addr: u64) -> Option<u32> {
        soc::code_addr(addr)
    }

    fn code_changed(&mut self, addr: u64) {
        let mut d = self.devices();
        d.code_changed(addr);
        let stale = !d.code.stale.is_empty();
        drop(d);
        self.note(self.line, stale);
    }

    fn reserve(&mut self, addr: u64) -> u64 {
        loop {
            let m = self.mark(addr).load(Acquire);
            if m & 1 == 0 {
                return m;
            }
            std::hint::spin_loop();
        }
    }

    fn store_reserved(&mut self, addr: u64, data: &[u8], old: u64, seen: u64) -> Result<bool, BusFault> {
        let Some(at) = self.ram(addr, data.len()) else { return self.write(addr, data).map(|()| true) };
        let watched = !self.open(at, data.len(), true);
        if watched {
            self.devices().before_access(at, data.len(), true);
        }
        let mark = self.mark(addr);
        if mark.compare_exchange(seen, seen | 1, SeqCst, Relaxed).is_err() {
            return Ok(false);
        }
        let p = self.round.ram + at;
        // SAFETY: in RAM, and the caller has checked the alignment.
        let done = unsafe {
            if let Ok(new) = data.try_into() {
                AtomicU64::from_ptr(p as _).compare_exchange(old.to_be(), u64::from_ne_bytes(new), SeqCst, Relaxed).is_ok()
            } else {
                let new = u32::from_ne_bytes(data.try_into().unwrap());
                AtomicU32::from_ptr(p as _).compare_exchange((old as u32).to_be(), new, SeqCst, Relaxed).is_ok()
            }
        };
        mark.store(seen + 2 * done as u64, Release);
        if done && watched {
            self.written(at, data.len());
        }
        Ok(done)
    }

    fn attention(&self) -> bool {
        self.attention
    }

    fn passed(&mut self) -> u64 {
        self.round.free.as_ref().map_or(0, |f| {
            let now = f.now();
            now - std::mem::replace(&mut self.ticked, now)
        })
    }
}

/// What one thread does in a round.
struct Slice<'a> {
    id: usize,
    t: &'a mut Thread,
    waits: &'a mut Waits,
    /// Steps so far.
    n: u64,
    ticked: u64,
    retired: u64,
    /// Times recompiled code was entered.
    runs: u64,
    /// It only waits for something.
    spinning: bool,
    /// In real time: it has also done something else in this round.
    worked: bool,
    halt: Option<Halt>,
    /// The next instruction may be one the machine stands in for.
    hooked: bool,
    /// Code to compile, with its physical address.
    wanted: Vec<(Key, u64)>,
    /// Host time it took, how much of that it only spun, and since when it
    /// does so now.
    took: Duration,
    idled: Duration,
    idle: Option<Instant>,
    /// Without real time: the step at which it last looked for something to do.
    yielded: u64,
}

impl Slice<'_> {
    /// Run up to `limit` steps in all. `alone`: no other thread runs now.
    fn run(&mut self, round: &Round, limit: u64, alone: bool) {
        let began = Instant::now();
        self.go_on(round, limit, alone);
        // Without real time nothing says that it has got out of its loop.
        if round.free.is_none() && self.n - self.yielded >= SPIN_SLICE {
            self.idle = None;
        }
        self.stop_idling();
        self.took += note(Track::Cpu(self.id), "Runs", began);
    }

    fn stop_idling(&mut self) {
        if let Some(since) = self.idle.take() {
            self.idled += note(Track::Cpu(self.id), "Waits in a loop", since);
        }
    }

    fn go_on(&mut self, round: &Round, limit: u64, alone: bool) {
        let line = self.t.irq & irq::EXTERNAL != 0;
        let mut port = Port { round, id: self.id, line, stale: false, called: false, attention: false, ticked: 0 };
        self.spinning = false;
        // Nobody can wait for a thread that runs alone.
        if !alone {
            round.flushes[self.id].set_running(self.t, true);
        }
        match &round.free {
            Some(f) => {
                self.go_free(&mut port, f);
                // Whatever it stopped for, the others have to stop for too.
                f.stop();
            }
            None => self.go(&mut port, limit, alone),
        }
        if !alone {
            round.flushes[self.id].set_running(self.t, false);
        }
        self.ticked = port.ticked;
        self.set_line(port.line);
        if !alone && !self.spinning {
            round.busy.fetch_sub(1, Relaxed);
        }
    }

    fn set_line(&mut self, on: bool) {
        if on { self.t.irq |= irq::EXTERNAL } else { self.t.irq &= !irq::EXTERNAL }
    }

    /// Have the other thread of the core drop what the tlbiel this one has
    /// just run names. False if it has not done so yet: then this one must
    /// not go on in this round.
    fn flush_other(&mut self, round: &Round, rb: u64, patience: u32) -> bool {
        // An entry the other one loads from now on came after the tlbiel, on
        // the console as well.
        let other = &round.flushes[self.id ^ 1];
        if round.tlbs[self.id ^ 1].nothing_for(rb) || !other.ask(rb) {
            return true;
        }
        (0..patience).any(|_| {
            // It may be waiting for this one in turn.
            round.flushes[self.id].answer(self.t);
            std::hint::spin_loop();
            !other.any.load(Acquire)
        })
    }

    fn go(&mut self, port: &mut Port, limit: u64, alone: bool) {
        let round = port.round;
        let mut inside = false;
        let mut looked = 0;
        self.yielded = self.n;
        while self.n < limit && self.t.running {
            round.flushes[self.id].answer(self.t);
            match self.t.event {
                None => {}
                Some(Event::Tlbiel(rb)) => {
                    self.t.event = None;
                    if !self.flush_other(round, rb, FLUSH_PATIENCE) {
                        return;
                    }
                }
                Some(_) => return,
            }
            if round.stops_at(self.id, self.t.pc) {
                return;
            }
            if std::mem::take(&mut port.attention) {
                self.set_line(port.line);
                if port.stale {
                    return;
                }
            }
            // They only hear of it after the round, so end it once nobody else
            // works: the kernel has all threads do something and then does the
            // same itself.
            if port.called && !alone && round.busy.load(Relaxed) == !self.spinning as usize {
                return;
            }
            if std::mem::take(&mut self.t.yield_hint) {
                let spun = self.n - self.yielded < SPIN_SLICE;
                self.yielded = self.n;
                looked = if spun { looked + 1 } else { 0 };
                if spun {
                    self.stop_idling();
                }
                self.idle = Some(Instant::now());
                if !self.spinning && !alone {
                    round.busy.fetch_sub(1, Relaxed);
                }
                self.spinning = true;
                if alone || looked > SPINS || round.busy.load(Relaxed) == 0 {
                    return;
                }
                (0..16).for_each(|_| std::hint::spin_loop());
            }
            let mut stuck = false;
            if !inside
                && !self.t.interrupt_due()
                && let Some((key, pa)) = self.place()
            {
                match round.jit.find(self.t, key) {
                    Found::Code(code) => {
                        let ran = round.jit.run(code, self.t, port, limit - self.n);
                        self.n += ran.insns;
                        self.retired += ran.insns;
                        self.runs += 1;
                        if ran.halt.is_some() {
                            self.halt = ran.halt;
                            return;
                        }
                        stuck = ran.bail || ran.insns == 0;
                        // What is left of the budget is not worth the
                        // interpreter: the end need not be exact.
                        if ran.insns == 0 && !ran.bail && self.n > 0 && !alone {
                            return;
                        }
                        if !stuck || self.n >= limit {
                            continue;
                        }
                    }
                    Found::None { hot: true } => self.wanted.push((key, pa)),
                    Found::None { hot: false } => {}
                }
            }
            let pc = self.t.pc;
            if round.hooks.iter().any(|h| h.near(pc)) {
                self.hooked = true;
                return;
            }
            let before = self.t.icount;
            if let Err(h) = self.t.step(port) {
                self.halt = Some(h);
                return;
            }
            self.n += 1;
            self.retired += self.t.icount - before;
            inside = !stuck && self.t.pc == pc.wrapping_add(4);
        }
    }

    fn wake(&mut self, free: &Free) {
        self.worked = true;
        if std::mem::take(&mut self.spinning) {
            free.awake.fetch_add(1, Relaxed);
            self.stop_idling();
        }
    }

    fn go_free(&mut self, port: &mut Port, free: &Free) {
        let round = port.round;
        let mut inside = false;
        let mut looked = 0;
        let mut worked_from = 0;
        // One that ends each round soon must not keep the others from starting.
        while self.t.running && (self.n == 0 || !free.stop.load(Acquire)) {
            round.flushes[self.id].answer(self.t);
            match self.t.event.take() {
                None => {}
                Some(Event::Tlbiel(rb)) if self.flush_other(round, rb, FREE_FLUSH_PATIENCE) => {}
                Some(e) => {
                    self.t.event = Some(e);
                    return;
                }
            }
            if port.stale || round.stops_at(self.id, self.t.pc) {
                return;
            }
            if std::mem::take(&mut self.t.yield_hint) {
                // Its clock still says what it did when the thread read it.
                let same = self.n - worked_from < SPIN_SLICE && self.waits.again(self.t);
                worked_from = self.n;
                looked = if same { looked + 1 } else { 0 };
                if !same {
                    self.wake(free);
                // By then it has seen what the others did before this round.
                } else if !self.spinning && looked > self.waits.seen.len() as u32 {
                    self.spinning = true;
                    self.idle = Some(Instant::now());
                    if free.awake.fetch_sub(1, Relaxed) == 1 && !free.drawing.load(Relaxed) {
                        return;
                    }
                }
                (0..if looked > SPINS { 256 } else { 16 }).for_each(|_| std::hint::spin_loop());
            }
            // The clock is too slow to read for single instructions.
            let attention = std::mem::take(&mut port.attention);
            if !inside || attention {
                self.t.tick(port.passed());
                // Get something done in each round, also when there is time to
                // make up for.
                if port.ticked == free.length && (self.n >= CHUNK || self.spinning) {
                    return;
                }
                port.line = free.lines[self.id].load(Relaxed);
                self.set_line(port.line);
            }
            // It has got out of its loop, or is about to.
            if self.n - worked_from >= SPIN_SLICE || self.t.interrupt_due() {
                self.wake(free);
                looked = 0;
            }
            let mut stuck = false;
            if !inside
                && !self.t.interrupt_due()
                && let Some((key, pa)) = self.place()
            {
                match round.jit.find(self.t, key) {
                    Found::Code(code) => {
                        let most = if free.stop.load(Relaxed) { STEP } else { CHUNK };
                        let ran = round.jit.run(code, self.t, port, most);
                        self.n += ran.insns;
                        self.retired += ran.insns;
                        self.runs += 1;
                        if ran.halt.is_some() {
                            self.halt = ran.halt;
                            return;
                        }
                        stuck = ran.bail || ran.insns == 0;
                        if !stuck {
                            continue;
                        }
                    }
                    Found::None { hot: true } if !round.jit.requested(key) => {
                        self.wanted.push((key, pa));
                        return;
                    }
                    Found::None { .. } => {}
                }
            }
            let pc = self.t.pc;
            if round.hooks.iter().any(|h| h.near(pc)) {
                self.hooked = true;
                return;
            }
            let before = self.t.icount;
            if let Err(h) = self.t.step(port) {
                self.halt = Some(h);
                return;
            }
            self.n += 1;
            self.retired += self.t.icount - before;
            inside = !stuck && self.t.pc == pc.wrapping_add(4);
        }
    }

    fn place(&mut self) -> Option<(Key, u64)> {
        let pa = self.t.code_phys()?;
        Some((Key { ea: self.t.pc, at: soc::code_addr(pa)?, mode: Mode::of(self.t) }, pa))
    }
}

/// What is left of a [`Slice`] after the round.
struct Outcome {
    id: usize,
    halt: Option<Halt>,
    hooked: bool,
    wanted: Vec<(Key, u64)>,
}

impl Machine {
    /// Whether the threads can run in parallel now. The stand-ins in `hle`
    /// are set up when the scheduler finds the kernel running.
    pub(crate) fn can_run_parallel(&self) -> bool {
        self.parallel && self.stages.iter().any(|s| s.1 == Stage::Hypervisor) && self.stages.iter().any(|s| s.1 == Stage::Kernel)
    }

    /// Run every running thread for up to `limit` instructions, or until one
    /// is at a breakpoint. The next call tells of that, before anyone goes on.
    pub(crate) fn round(&mut self, limit: u64, breakpoints: &[u64]) -> Option<Stop> {
        let at_breakpoint = |t: usize, c: &Thread| c.running && breakpoints.contains(&c.pc) && self.bp_thread.is_none_or(|b| b == t);
        if let Some(t) = self.cpus.iter().enumerate().position(|(t, c)| at_breakpoint(t, c)) {
            self.cur = t;
            return Some(Stop::Breakpoint(self.cpus[t].pc));
        }
        if self.jit.is_none() && !self.start_jit() || self.in_parallel.is_none() && !self.start_parallel() {
            self.parallel = false;
            return None;
        }
        let began = Instant::now();
        if self.icount.abs_diff(self.stage_at) >= STAGE_EVERY {
            self.stage_at = self.icount;
            self.note_stage(self.cur);
        }
        self.tend_jit();
        let limit = limit.min(ROUND);
        self.soc.gpu.defer = true;
        let running = std::array::from_fn(|t| self.cpus[t].running);
        let free = (self.real_time && self.in_parallel.as_ref().unwrap().pool.hosts() > THREADS).then(|| Free {
            from: self.pace.due(Instant::now(), self.ticks),
            length: self.next_outside_deadline().min(LONGEST),
            stop: AtomicBool::new(false),
            lines: std::array::from_fn(|t| AtomicBool::new(self.soc.iic.line(t))),
            running,
            awake: AtomicUsize::new(self.running()),
            drawing: AtomicBool::new(false),
            asked: AtomicU64::new(0),
        });
        let state = self.in_parallel.as_mut().unwrap();
        for (known, t) in state.tlbs.iter_mut().zip(&self.cpus) {
            if !Arc::ptr_eq(known, t.tlb.index()) {
                *known = t.tlb.index().clone();
            }
        }
        let ram = self.soc.ram.as_mut_ptr() as usize;
        let mut round = Round {
            card: self.soc.gpu.renderer.pages().map(Pages::shared),
            slots: self.soc.gpu.renderer.pages().map(|p| p.slots().clone()),
            code: self.soc.code.shared(),
            devices: Mutex::new(&mut self.soc),
            ram,
            marks: &state.marks,
            flushes: &state.flushes,
            tlbs: &state.tlbs,
            jit: self.jit.as_ref().unwrap(),
            hooks: &self.hooks,
            breakpoints,
            bp_thread: self.bp_thread,
            busy: AtomicUsize::new(0),
            left: AtomicUsize::new(0),
            waiting: AtomicUsize::new(0),
            waited: AtomicU64::new(0),
            commands: AtomicU64::new(0),
            free,
        };
        let mut slices = Vec::with_capacity(THREADS);
        for (id, (t, waits)) in self.cpus.iter_mut().zip(&mut state.waits).enumerate().filter(|(_, (t, _))| t.running) {
            let mut s = Slice {
                id,
                t,
                waits,
                n: 0,
                ticked: 0,
                retired: 0,
                runs: 0,
                spinning: false,
                worked: false,
                halt: None,
                hooked: false,
                wanted: Vec::new(),
                took: Duration::ZERO,
                idled: Duration::ZERO,
                idle: None,
                yielded: 0,
            };
            // Most threads that spin will go on doing so, which is not worth
            // a host thread. An interrupt gives them something to do.
            if round.free.is_none() && state.spinning[id] && !s.t.interrupt_due() {
                s.run(&round, SPIN_SLICE.min(limit), true);
            }
            slices.push(Mutex::new(s));
        }
        let ready = |s: &mut Slice| !s.spinning && s.halt.is_none() && !s.hooked && s.t.event.is_none() && s.t.running;
        let work: Vec<_> = slices.iter_mut().filter_map(|s| ready(s.get_mut().unwrap()).then_some(&*s)).collect();
        let room = !work.is_empty() && work.len() < state.pool.hosts();
        let beside = room && {
            let g = &mut round.devices().gpu;
            if g.behind() {
                g.renderer.begin_beside();
            }
            g.behind()
        };
        if let Some(f) = &round.free {
            f.drawing.store(beside, Relaxed);
        }
        let drew = beside;
        self.load.stopped += stopped(began);
        for part in work.chunks(state.pool.hosts()) {
            round.busy.store(part.len(), Relaxed);
            round.left.store(part.len(), Relaxed);
            state.pool.run(part.len() + beside as usize, &|k| match part.get(k) {
                Some(s) => {
                    s.lock().unwrap().run(&round, limit, false);
                    round.left.fetch_sub(1, Relaxed);
                }
                None => round.graphics(),
            });
        }
        drop(work);
        let ended = Instant::now();
        self.load.devices += *round.waited.get_mut();
        self.load.commands += *round.commands.get_mut();
        let free = round.free.take();
        drop(round);
        self.soc.gpu.renderer.end_beside(&self.soc.ram);
        let (mut longest, mut idle, mut runs) = (0, true, 0);
        let mut outcomes = Vec::with_capacity(THREADS);
        let ticks = free.as_ref().map(Free::now);
        for s in slices {
            let s = s.into_inner().unwrap();
            state.spinning[s.id] = s.spinning;
            idle &= match ticks {
                // Before anything sets the time base.
                Some(ticks) => {
                    s.t.tick(ticks - s.ticked);
                    s.spinning && !s.worked
                }
                None => s.spinning && s.n < SPIN_SLICE && s.waits.again(s.t),
            };
            longest = longest.max(s.n);
            self.icount += s.retired;
            runs += s.runs;
            self.load.busy[s.id] += nanos(s.took.saturating_sub(s.idled));
            outcomes.push(Outcome { id: s.id, halt: s.halt, hooked: s.hooked, wanted: s.wanted });
        }
        self.entered += runs;
        if let Some(ticks) = ticks {
            self.cpus.iter_mut().zip(running).filter(|(_, r)| !r).for_each(|(c, _)| c.tick(ticks));
        }
        for (f, t) in state.flushes.iter().zip(&mut self.cpus) {
            f.answer(t);
        }
        self.soc.gpu.defer = false;
        // In real time the threads get to see what came of the graphics
        // commands, or of a device that was due, before any time is skipped.
        let asked = free.as_ref().map_or(0, |f| f.asked.load(Relaxed));
        let news = free.is_some_and(|f| drew || self.soc.gpu.kicked() || self.soc.gpu.behind() || ticks == Some(f.length));
        // With all threads waiting there is nothing to go beside, and what
        // they wait for may be this.
        let beside = room && !idle && self.soc.gpu.can_go_beside();
        let commands = Instant::now();
        // The display only gets to know of this round's time further down.
        self.soc.gpu.display.ahead = ticks.unwrap_or(0);
        self.soc.gpu_catch_up(beside);
        self.soc.gpu.display.ahead = 0;
        self.load.commands += nanos(note(Track::Commands, "Runs commands", commands));
        let mut stop = None;
        for o in outcomes {
            self.cur = o.id;
            if let Some(h) = o.halt {
                stop = Some(Stop::Halt(h));
                break;
            }
            self.after_step(o.id);
            for (key, pa) in o.wanted {
                self.request_code(key, pa);
            }
            if o.hooked {
                stop = self.run_slice(o.id, 1, &[]);
                if stop.is_some() {
                    break;
                }
            }
        }
        if let Some(j) = &mut self.jit {
            j.poll(false);
        }
        if let Some(ticks) = ticks {
            self.elapse_outside(ticks, ticks - asked);
        } else {
            self.time_acc += longest;
            let ticks = self.time_acc / INSNS_PER_TICK;
            self.time_acc %= INSNS_PER_TICK;
            self.elapse(ticks);
        }
        if idle && !news && stop.is_none() && !self.cpus.iter().any(|c| c.running && c.interrupt_due()) {
            self.skip_ahead();
        }
        self.load.stopped += stopped(ended);
        stop
    }

    fn start_parallel(&mut self) -> bool {
        match Parallel::new() {
            Ok(p) => self.in_parallel = Some(p),
            Err(e) => self.hle_log.push((self.icount, format!("no threads to run in parallel: {e}"))),
        }
        self.in_parallel.is_some()
    }
}
