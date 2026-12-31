//! Threads: which one runs on which processor, and what the others wait for.
//!
//! The rules are those of Windows NT: 32 priorities, the highest one that is
//! ready runs, equals take turns, and an object that becomes signalled lets
//! waiting threads go in the order they came. Unlike on a PC, a thread stays
//! on the one processor it was given.
//!
//! The kernel runs on the host while all processors stand still, so it can
//! change threads on any of them and needs no interrupts between them, except
//! where a program has them turned off.

use std::collections::VecDeque;

use xe_cpu::state::{Xer, msr, spr};
use xe_machine::iic::prio;

use crate::after::After;
use crate::calls;
use crate::kernel::{Kernel, Out, TICKS_PER_UNIT, status};
use crate::memory::{self, Area};

/// Priorities of the two kinds of process: lowest, normal and highest. As
/// observed; the Xenia project (`kernel_state.cc`) has the same numbers.
const TITLE: Class = Class { low: 10, normal: 13, high: 17 };
const SYSTEM: Class = Class { low: 2, normal: 5, high: 9 };
/// Milliseconds a thread runs before an equal gets its turn.
const TURN: u32 = 20;
/// The processors that are the system's alone near the end of every picture,
/// and for how many of the machine's ticks: a millisecond (both observed).
const RESERVED: std::ops::Range<usize> = 2..6;
const RESERVE: u64 = 10_000 * TICKS_PER_UNIT;
/// State of threads in translated 32-bit mode, with the vector and
/// floating-point units on.
const MODE: u64 = msr::VMX | msr::EE | msr::FP | msr::ME | msr::IR | msr::DR;
/// Interrupt request level from which on threads do not change.
pub const DISPATCH: u8 = 2;

pub const THREAD_SIZE: u32 = 0xAC0;
/// Offsets in a processor's control block, which r13 points to. Programs read
/// some of them directly.
pub mod pcr {
    pub const TLS: u32 = 0;
    pub const LEVEL: u32 = 0x18;
    pub const SELF: u32 = 0x34;
    pub const STACK: u32 = 0x70;
    pub const THREAD: u32 = 0x100;
    pub const IDLE: u32 = 0x108;
    pub const NUMBER: u32 = 0x10C;
    pub const MASK: u32 = 0x110;
    /// Our own: whether something waits for the level to go down, and whose
    /// code runs, 1 for the title's and 2 for the system's.
    pub const PENDING: u32 = 0x3F0;
    pub const WHOSE: u32 = 0x3F4;
    /// Whether another thread may be ready to run here.
    pub const OTHERS: u32 = 0x3F8;
}

/// Offsets in a thread's object.
pub mod kthread {
    pub const STACK: u32 = 0x5C;
    pub const TLS: u32 = 0x68;
    pub const PRIORITY: u32 = 0x70;
    pub const PROCESS: u32 = 0x84;
    pub const BASE_PRIORITY: u32 = 0xB9;
    pub const NUMBER: u32 = 0xBF;
    /// What the call that made the stack returned.
    pub const STACK_MADE: u32 = 0xD0;
    pub const EXIT_CODE: u32 = 0x140;
    pub const ID: u32 = 0x14C;
    pub const START: u32 = 0x150;
    /// Our own: how many regions it is in that it has to leave before it can
    /// be ended.
    pub const CRITICAL: u32 = 0xAB0;
}

/// Offsets in a call that waits for its thread. From the Xenia project
/// (`xthread.h`).
pub mod apc {
    pub const QUEUED: u32 = 3;
    pub const ROUTINE: u32 = 0x18;
    pub const CONTEXT: u32 = 0x1C;
}

/// Types of objects that can be waited for, in their first byte.
pub mod kind {
    pub const EVENT: u8 = 0;
    pub const AUTO_EVENT: u8 = 1;
    pub const MUTANT: u8 = 2;
    pub const QUEUE: u8 = 4;
    pub const SEMAPHORE: u8 = 5;
    pub const THREAD: u8 = 6;
    pub const TIMER: u8 = 8;
    pub const AUTO_TIMER: u8 = 9;
}

#[derive(Clone, Copy, Default, PartialEq)]
struct Class {
    low: i32,
    normal: i32,
    high: i32,
}

xe_state::state!(Class { low, normal, high });

/// The registers of a thread that is not running.
#[derive(Clone)]
pub struct Context {
    pub gpr: [u64; 32],
    fpr: [u64; 32],
    vr: [u128; 128],
    pub lr: u64,
    ctr: u64,
    cr: u32,
    xer: Xer,
    fpscr: u32,
    vscr: u32,
    msr: u64,
    pub pc: u64,
}

xe_state::state!(Context { gpr, fpr, vr, lr, ctr, cr, xer, fpscr, vscr, msr, pc });

impl Default for Context {
    fn default() -> Self {
        // As the unit comes out of reset: denormals count as zero.
        let vscr = 0x1_0000;
        let (gpr, fpr, vr, xer) = ([0; 32], [0; 32], [0; 128], Xer::default());
        Context { gpr, fpr, vr, lr: 0, ctr: 0, cr: 0, xer, fpscr: 0, vscr, msr: MODE, pc: 0 }
    }
}

#[derive(Default)]
struct Frame {
    context: Context,
    level: u8,
    system: bool,
    after: After,
}

xe_state::state!(Frame { context, level, system, after });

/// A function to call on a processor as soon as its level is below
/// [`DISPATCH`]. It runs at that level, so one is over before the next begins.
/// `system` tells whether it belongs to the system, whatever thread it
/// interrupts.
enum Deferred {
    /// The object of a program's: {type, list: 8 bytes, function, context, 2
    /// arguments}.
    Object { at: u32, system: bool },
    /// The kernel's own.
    Call { pc: u32, args: Vec<u32>, system: bool, after: After },
}

xe_state::state_enum!(Deferred { Object { at, system }, Call { pc, args, system, after } });

impl Default for Deferred {
    fn default() -> Self {
        Deferred::Object { at: 0, system: false }
    }
}

impl Deferred {
    fn is_object(&self, object: u32) -> bool {
        matches!(self, Deferred::Object { at, .. } if *at == object)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub enum State {
    Ready {
        since: u64,
    },
    #[default]
    Running,
    Waiting(Wait),
    Ended,
}

xe_state::state_enum!(State { Ready { since }, Running, Waiting(wait), Ended });

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Wait {
    pub objects: Vec<u32>,
    pub all: bool,
    /// In units of 100 ns since the start.
    pub until: Option<u64>,
    pub alertable: bool,
    since: u64,
}

xe_state::state!(Wait { objects, all, until, alertable, since });

#[derive(Debug, Clone, Copy, Default)]
pub struct Apc {
    /// Its object, or 0 if a program does not know that there is one.
    pub at: u32,
    pub pc: u32,
    pub args: [u32; 3],
}

xe_state::state!(Apc { at, pc, args });

#[derive(Default)]
pub struct Thread {
    pub at: u32,
    pub id: u32,
    pub context: Context,
    pub cpu: usize,
    /// Whether what it runs now belongs to the system and not to the title.
    pub system: bool,
    /// Whether it was made for the title and ends with it.
    is_titles: bool,
    pub state: State,
    pub suspended: u32,
    class: Class,
    /// Above or below the normal priority of its class.
    offset: i32,
    pub priority: i32,
    /// How much higher it ranks for now, since what it waited for has come.
    boost: i32,
    pub never_boosted: bool,
    turn: u32,
    frames: Vec<Frame>,
    /// Calls that are only made while it waits for something.
    pub apcs: VecDeque<Apc>,
    tls: u32,
    /// Its highest address, its lowest one, and the start of its memory.
    stack: (u32, u32, u32),
}

#[rustfmt::skip]
xe_state::state!(Thread {
    at, id, context, cpu, system, is_titles, state, suspended, class, offset, priority, boost, never_boosted, turn, frames, apcs, tls, stack,
});

impl Thread {
    fn is_idle(&self) -> bool {
        self.priority < 0
    }

    /// Where its value of a slot is.
    pub fn slot(&self, i: u32) -> Option<u32> {
        (i < TLS_SLOTS && self.tls != 0).then(|| self.tls - 4 * (i + 1))
    }

    /// The priority that counts now.
    fn rank(&self) -> i32 {
        (self.priority + self.boost).min(self.class.high.max(self.priority))
    }

    fn rate(&mut self) {
        self.priority = (self.class.normal + self.offset).clamp(self.class.low, self.class.high);
    }
}

#[derive(Default)]
pub struct Cpu {
    /// Its control block.
    pub block: u32,
    /// The thread it runs. If there is nothing to do, that is its idle thread.
    pub thread: u32,
    idle: u32,
    /// Where in RAM its level is. Its program changes that by itself.
    level_at: usize,
    /// What [`pcr::PENDING`] and [`pcr::OTHERS`] say.
    shown: [bool; 2],
    /// Whether others were ready when it was decided who runs.
    others: bool,
    deferred: VecDeque<Deferred>,
    /// The stack for those.
    deferred_stack: u32,
    /// Another thread may have to run.
    stir: bool,
    /// The one that runs lets any other go first.
    makes_way: bool,
}

xe_state::state!(Cpu { block, thread, idle, level_at, shown, others, deferred, deferred_stack, stir, makes_way });

/// How to start a thread.
pub struct Start {
    pub system: bool,
    pub suspended: bool,
    pub stack: u32,
    pub pc: u32,
    pub args: [u32; 2],
    pub cpu: usize,
    pub tls: Tls,
}

/// The variables of a title that each thread has its own copy of.
#[derive(Debug, Clone, Default)]
pub struct Tls {
    pub size: u32,
    pub data: Vec<u8>,
}

xe_state::state!(Tls { size, data });

/// Slots for [`KeTlsAlloc`](crate::calls), in front of the variables.
pub const TLS_SLOTS: u32 = 64;

impl Kernel {
    pub(crate) fn start_cpus(&mut self) {
        for i in 0..self.machine.cpus.len() {
            let block = self.data(0x400, 0x1000);
            let idle = self.data(THREAD_SIZE, 0x20);
            let (stack, deferred) = (self.stack(true, 0x4000).unwrap(), self.stack(true, 0x1_0000).unwrap());
            let number = i as u8;
            self.w32(block + pcr::SELF, block);
            self.w32(block + pcr::IDLE, idle);
            self.w8(block + pcr::NUMBER, number);
            self.w32(block + pcr::MASK, 1 << i);
            let mut thread = self.thread_at(idle, i, true, stack);
            thread.priority = -1;
            thread.id = 0;
            self.next_id = 0;
            thread.state = State::Running;
            self.threads.insert(idle, thread);
            let deferred_stack = deferred.0 - 0x80;
            let level_at = self.memory.translate(block + pcr::LEVEL).unwrap().0 as usize;
            self.cpus.push(Cpu {
                block,
                thread: idle,
                idle,
                level_at,
                shown: [false; 2],
                others: false,
                deferred: VecDeque::new(),
                deferred_stack,
                stir: false,
                makes_way: false,
            });
            self.load(i, idle);
        }
    }

    fn thread_at(&mut self, at: u32, cpu: usize, system: bool, stack: (u32, u32, u32)) -> Thread {
        let mut context = Context::default();
        context.gpr[1] = stack.0 as u64 - 0x80;
        self.next_id += 4;
        let id = self.next_id + if system { 0xFB00_0000 } else { 0xF900_0000 } - 4;
        let class = if system { SYSTEM } else { TITLE };
        Thread {
            at,
            id,
            context,
            cpu,
            system,
            is_titles: !system,
            state: State::Ready { since: 0 },
            suspended: 0,
            class,
            offset: 0,
            priority: class.normal,
            boost: 0,
            never_boosted: false,
            turn: TURN,
            frames: Vec::new(),
            apcs: VecDeque::new(),
            tls: 0,
            stack,
        }
    }

    /// Have the thread that called go on on another stack.
    pub fn use_stack(&mut self, sp: u64, from: u32, top: u32, low: u32) {
        let at = self.current();
        (self.me().stack.0, self.me().stack.1) = (top, low);
        self.words(at + kthread::STACK, &[top, low]);
        self.w32(at + kthread::STACK_MADE, from);
        let block = self.cpus[self.here()].block;
        self.words(block + pcr::STACK, &[top, low]);
        self.machine.cpu_mut().gpr[1] = sp;
    }

    /// Free what [`Self::stack`] made.
    pub fn free_stack(&mut self, low: u32) {
        let system = (memory::SYSTEM_SMALL.start..memory::SYSTEM_SMALL.end).contains(&low);
        self.memory.release(low.wrapping_sub(stack_area(system).page));
    }

    /// Memory for a stack: its highest address, its lowest one and the start
    /// of what was reserved. Below it is a page that nothing may touch.
    pub fn stack(&mut self, system: bool, size: u32) -> Option<(u32, u32, u32)> {
        let area = stack_area(system);
        let size = size.max(0x4000).next_multiple_of(area.page);
        let base = self.memory.reserve(area, 0, size + area.page, memory::protect::READ_WRITE, true)?;
        let low = base + area.page;
        if !self.memory.commit(low, size, memory::protect::READ_WRITE) {
            self.memory.release(base);
            return None;
        }
        self.tidy();
        Some((low + size, low, base))
    }

    /// Make a thread in the object at `at`.
    pub fn start_thread(&mut self, at: u32, s: Start) -> bool {
        let Some(stack) = self.stack(s.system, s.stack) else { return false };
        let Some(tls) = self.pool(TLS_SLOTS * 4 + s.tls.size) else { return false };
        let tls = tls + TLS_SLOTS * 4;
        self.write(tls, &s.tls.data);
        let mut thread = self.thread_at(at, s.cpu, s.system, stack);
        thread.tls = tls;
        thread.context.pc = s.pc as u64;
        thread.context.lr = self.thread_exit as u64;
        thread.context.gpr[3] = s.args[0] as u64;
        thread.context.gpr[4] = s.args[1] as u64;
        thread.suspended = s.suspended as u32;
        thread.state = State::Ready { since: self.turns() };
        self.w8(at, kind::THREAD);
        self.empty_list(at + 8);
        self.empty_list(at + 0x10);
        self.w32(at + kthread::STACK, stack.0);
        self.w32(at + kthread::STACK + 4, stack.1);
        self.w32(at + kthread::STACK_MADE, stack.0);
        self.w32(at + kthread::TLS, tls);
        self.w32(at + kthread::PROCESS, if s.system { self.system_process } else { self.title_process });
        self.w8(at + kthread::NUMBER, s.cpu as u8);
        self.w32(at + kthread::ID, thread.id);
        self.w32(at + kthread::START, s.pc);
        self.threads.insert(at, thread);
        self.show_priority(at);
        self.stir(s.cpu);
        true
    }

    /// Have a new thread go through another function before its own.
    pub fn begin_with(&mut self, at: u32, pc: u32) {
        let lr = self.call_return as u64;
        let Some(t) = self.thread(at) else { return };
        let mut c = t.context.clone();
        c.gpr[1] -= 0x200;
        (c.pc, c.lr) = (pc as u64, lr);
        t.frames.push(Frame { context: std::mem::replace(&mut t.context, c), level: 0, system: t.system, after: After::Nothing });
    }

    fn show_priority(&mut self, at: u32) {
        let Some(t) = self.thread_or_ended(at) else { return };
        let (priority, base) = (t.rank() as u8, (t.class.normal + t.offset) as u8);
        self.w8(at + kthread::PRIORITY, priority);
        self.w8(at + kthread::BASE_PRIORITY, base);
    }

    fn turns(&mut self) -> u64 {
        self.turns += 1;
        self.turns
    }

    /// The processor whose program called the kernel or was interrupted.
    pub fn here(&self) -> usize {
        self.machine.cur
    }

    /// The thread that called.
    pub fn current(&self) -> u32 {
        self.cpus[self.here()].thread
    }

    pub fn thread(&mut self, at: u32) -> Option<&mut Thread> {
        self.threads.get_mut(&at)
    }

    /// The same, also for one that ended and whose object is still in use.
    pub fn thread_or_ended(&mut self, at: u32) -> Option<&mut Thread> {
        self.threads.get_mut(&at).or_else(|| self.ended.get_mut(&at))
    }

    pub fn me(&mut self) -> &mut Thread {
        let at = self.current();
        self.threads.get_mut(&at).unwrap()
    }

    /// Copy a processor's registers to the thread it runs.
    fn store(&mut self, cpu: usize) {
        let (c, at) = (&self.machine.cpus[cpu], self.cpus[cpu].thread);
        self.threads.get_mut(&at).unwrap().context = registers(c);
    }

    /// Have a processor go on with a thread.
    fn load(&mut self, cpu: usize, at: u32) {
        let block = self.cpus[cpu].block;
        let t = self.threads.get_mut(&at).unwrap();
        t.state = State::Running;
        t.context.gpr[13] = block as u64;
        let (tls, stack, halt, whose) = (t.tls, t.stack, t.is_idle() && t.frames.is_empty(), whose(t.system));
        set_registers(&mut self.machine.cpus[cpu], &t.context);
        self.halt(cpu, halt);
        self.cpus[cpu].thread = at;
        self.w32(block + pcr::TLS, tls);
        self.words(block + pcr::STACK, &[stack.0, stack.1]);
        self.w32(block + pcr::THREAD, at);
        self.w32(block + pcr::WHOSE, whose);
    }

    /// Have what the thread that called runs belong to the system or not.
    pub fn set_process(&mut self, system: bool) {
        self.me().system = system;
        let block = self.cpus[self.here()].block;
        self.w32(block + pcr::WHOSE, whose(system));
    }

    /// Stop a processor until something interrupts it, or have it go on.
    fn halt(&mut self, cpu: usize, stop: bool) {
        self.machine.cpus[cpu].running = !stop;
        // An interrupt that is already there has to start it again.
        self.machine.soc.iic.dirty = true;
    }

    /// Look for something better to run on a processor when the kernel is done.
    pub fn stir(&mut self, cpu: usize) {
        self.cpus[cpu].stir = true;
    }

    /// Have the thread that called let another go first. On a real kernel that
    /// can also be one that ranks lower.
    pub fn make_way(&mut self) {
        let cpu = self.here();
        self.me().turn = 0;
        self.cpus[cpu].makes_way = true;
        self.stir(cpu);
    }

    /// Let the best threads run. Called when the kernel is done with what it
    /// was called for.
    pub(crate) fn schedule(&mut self) {
        // Twice, since a thread can move to a processor that had its turn, and
        // a deferred call may need another thread first.
        for cpu in (0..self.cpus.len()).chain(0..self.cpus.len()) {
            let c = &self.cpus[cpu];
            if c.deferred.is_empty() && !c.stir || self.level(cpu) >= DISPATCH {
                continue;
            }
            if !self.may_interrupt(cpu) {
                self.machine.soc.iic.raise(cpu, prio::IPI1);
                continue;
            }
            // On top of a thread that waits, it would end the wait.
            let runs = self.threads[&self.cpus[cpu].thread].state == State::Running;
            if runs && let Some(next) = self.cpus[cpu].deferred.pop_front() {
                self.call_deferred(cpu, next);
                continue;
            }
            self.cpus[cpu].stir = false;
            let makes_way = std::mem::take(&mut self.cpus[cpu].makes_way);
            let now = self.cpus[cpu].thread;
            let current = &self.threads[&now];
            let reserved = self.reserved_until.is_some() && RESERVED.contains(&cpu);
            let may_run = |t: &Thread| t.suspended == 0 && !(reserved && t.is_titles);
            let goes_on = current.state == State::Running && current.cpu == cpu && may_run(current);
            let ready = self.threads.values().filter(|t| t.cpu == cpu && may_run(t) && !t.is_idle());
            let ready = ready.filter_map(|t| if let State::Ready { since } = t.state { Some((-t.rank(), since, t.at)) } else { None });
            let (best, count) = ready.fold((None, 0), |(best, n), t| (Some(best.map_or(t, |b| t.min(b))), n + 1));
            let next = match best {
                Some((p, _, at)) if !goes_on || makes_way || -p > current.rank() || -p == current.rank() && current.turn == 0 => at,
                _ if goes_on => {
                    self.cpus[cpu].others = count > 0;
                    continue;
                }
                _ => self.cpus[cpu].idle,
            };
            self.cpus[cpu].others = count > 1 || goes_on && !current.is_idle();
            self.store(cpu);
            let since = self.turns();
            let current = self.threads.get_mut(&now).unwrap();
            if current.state == State::Running {
                // Who is interrupted in its turn is the first to go on.
                current.state = State::Ready { since: if current.turn > 0 { 0 } else { since } };
            }
            let to = current.cpu;
            if to != cpu {
                self.stir(to);
            }
            if self.threads[&now].state == State::Ended {
                self.bury(now);
            }
            let next_turn = &mut self.threads.get_mut(&next).unwrap().turn;
            if *next_turn == 0 {
                *next_turn = TURN;
            }
            self.load(cpu, next);
        }
    }

    /// Keep some processors for the system's threads for a while. Without this
    /// they would never run next to a title that is always busy, since they
    /// rank lower.
    pub(crate) fn reserve(&mut self) {
        self.reserved_until = Some(self.ticks() + RESERVE);
        self.machine.cpu_mut().sprs[spr::DEC as usize] = RESERVE;
        RESERVED.for_each(|cpu| self.stir(cpu));
    }

    /// Give them back if it is time.
    pub(crate) fn end_reserve(&mut self) {
        if self.reserved_until.is_some_and(|until| until <= self.ticks()) {
            self.reserved_until = None;
            RESERVED.for_each(|cpu| self.stir(cpu));
        }
    }

    /// Whether a processor can be taken away from its program: it has
    /// interrupts on, or cannot go on anyway.
    fn may_interrupt(&self, cpu: usize) -> bool {
        let c = &self.machine.cpus[cpu];
        !c.running || c.msr & msr::EE != 0 || self.threads[&self.cpus[cpu].thread].state != State::Running
    }

    /// Free what an ended thread had.
    fn bury(&mut self, at: u32) {
        let t = self.threads.remove(&at).unwrap();
        self.memory.release(t.stack.2);
        self.free(t.tls - TLS_SLOTS * 4);
        if self.objects.contains_key(&at) {
            self.ended.insert(at, t);
        }
        self.release_object(at);
    }

    /// A millisecond has passed.
    pub(crate) fn tick(&mut self) {
        self.show_time();
        let now = self.now();
        let due: Vec<u32> = self.timers.iter().filter(|t| t.1.due <= now).map(|t| *t.0).collect();
        for at in due {
            self.expire(at);
        }
        let late = self.threads.values().filter_map(|t| match &t.state {
            State::Waiting(w) if w.until.is_some_and(|u| u <= now) => Some((w.until, w.since, t.at)),
            _ => None,
        });
        let mut late: Vec<_> = late.collect();
        late.sort();
        for (.., at) in late {
            // A wait for nothing is a delay, and that has succeeded.
            let State::Waiting(w) = &self.threads[&at].state else { continue };
            let result = if w.objects.is_empty() { status::SUCCESS } else { status::TIMEOUT };
            self.go_on(at, result, 0);
        }
        for cpu in 0..self.cpus.len() {
            let at = self.cpus[cpu].thread;
            let t = self.threads.get_mut(&at).unwrap();
            t.turn = t.turn.saturating_sub(1);
            if t.turn == 0 {
                if t.boost > 0 {
                    (t.boost, t.turn) = (t.boost - 1, TURN);
                    self.show_priority(at);
                }
                self.stir(cpu);
            }
        }
    }

    // ---- waiting --------------------------------------------------------

    /// The time an argument names: 100 ns units since the start.
    pub fn deadline(&mut self, at: u32) -> Option<u64> {
        (at != 0).then(|| {
            let t = self.r64(at) as i64;
            self.when(t)
        })
    }

    /// The same for a value: negative ones count from now, others are dates.
    pub fn when(&self, t: i64) -> u64 {
        if t <= 0 { self.now().saturating_add(t.unsigned_abs()) } else { (t as u64).saturating_sub(self.epoch) }
    }

    /// Have the thread that called wait. Its call returns the result, now or
    /// when it goes on.
    pub fn wait(&mut self, objects: Vec<u32>, all: bool, alertable: bool, until: Option<u64>) -> Out {
        let me = self.current();
        if alertable && let Some(apc) = self.me().apcs.pop_front() {
            self.machine.cpu_mut().gpr[3] = status::USER_APC as u64;
            self.call_apc(self.here(), apc);
            return Out::Nothing;
        }
        if let Some(result) = self.take(me, &objects, all) {
            return result.into();
        }
        if until.is_some_and(|u| u <= self.now()) {
            self.stir(self.here());
            self.me().turn = 0;
            return if objects.is_empty() { status::SUCCESS } else { status::TIMEOUT }.into();
        }
        let since = self.turns();
        self.change_state(me, State::Waiting(Wait { objects, all, until, alertable, since }));
        self.stir(self.here());
        Out::Nothing
    }

    /// Have a thread's wait begin or end, and tell the functions that programs
    /// have on their own processor what is waited for.
    fn change_state(&mut self, at: u32, state: State) {
        let waits = |s: &State| if let State::Waiting(w) = s { w.objects.clone() } else { Vec::new() };
        let new = waits(&state);
        let old = waits(&std::mem::replace(&mut self.threads.get_mut(&at).unwrap().state, state));
        for (objects, change) in [(old, u32::MAX), (new, 1)] {
            for o in objects {
                let count = self.posted + calls::waits(o);
                let n = self.r32(count);
                self.w32(count, n.wrapping_add(change));
            }
        }
    }

    /// The same, but do something more before the call returns. `after` gets
    /// what the wait returned and sets what the call returns.
    pub(crate) fn wait_then(&mut self, object: u32, alertable: bool, until: Option<u64>, after: After) -> Out {
        self.then(after);
        if let Out::Value(v) = self.wait(vec![object], false, alertable, until) {
            self.machine.cpu_mut().gpr[3] = v;
        }
        Out::Nothing
    }

    /// Go on with `after` when everything is done that is begun after this on
    /// the thread that called: calls of programs' functions and waits.
    pub(crate) fn then(&mut self, after: After) {
        let (cpu, level, stub) = (self.here(), self.level(self.here()), self.call_return);
        self.store(cpu);
        let (context, system) = (self.me().context.clone(), self.me().system);
        self.me().frames.push(Frame { context, level, system, after });
        self.machine.cpu_mut().pc = stub as u64;
    }

    /// End a thread's wait, and have it rank higher for a while. As in Windows
    /// NT, each turn it uses up takes one off that again.
    fn go_on(&mut self, at: u32, result: u32, boost: i32) {
        let since = self.turns();
        let running = self.cpus.iter().position(|c| c.thread == at);
        // It may not have been taken off its processor yet.
        self.change_state(at, if running.is_some() { State::Running } else { State::Ready { since } });
        let t = self.threads.get_mut(&at).unwrap();
        if !t.never_boosted {
            t.boost = t.boost.max(boost.clamp(0, 15));
        }
        t.context.gpr[3] = result as u64;
        t.turn = TURN;
        if let Some(cpu) = running {
            self.machine.cpus[cpu].gpr[3] = result as u64;
        }
        let cpu = t.cpu;
        self.show_priority(at);
        self.stir(cpu);
    }

    /// Whether `thread` need not wait for these objects, and what the wait
    /// returns. Changes the objects as a wait that is over does.
    fn take(&mut self, thread: u32, objects: &[u32], all: bool) -> Option<u32> {
        let free: Vec<bool> = objects.iter().map(|&o| self.is_signalled(o, thread)).collect();
        if all && !free.is_empty() {
            free.iter().all(|&f| f).then(|| objects.iter().for_each(|&o| self.consume(o, thread)))?;
            return Some(status::SUCCESS);
        }
        let i = free.iter().position(|&f| f)?;
        self.consume(objects[i], thread);
        Some(i as u32)
    }

    fn is_signalled(&mut self, at: u32, thread: u32) -> bool {
        self.r32(at + 4) as i32 > 0 || self.r8(at) == kind::MUTANT && self.r32(at + 0x18) == thread
    }

    fn consume(&mut self, at: u32, thread: u32) {
        let state = self.r32(at + 4);
        match self.r8(at) {
            kind::AUTO_EVENT | kind::AUTO_TIMER => self.w32(at + 4, 0),
            kind::SEMAPHORE => self.w32(at + 4, state - 1),
            kind::MUTANT => {
                self.w32(at + 4, state.wrapping_sub(1));
                self.w32(at + 0x18, thread);
            }
            _ => {}
        }
    }

    /// Let threads go on that wait for an object which has just changed.
    fn signalled(&mut self, object: u32, boost: i32) {
        loop {
            let waiting = self.threads.values().filter_map(|t| match &t.state {
                State::Waiting(w) if w.objects.contains(&object) => Some((w.since, t.at)),
                _ => None,
            });
            let mut waiting: Vec<_> = waiting.collect();
            waiting.sort();
            let released = waiting.into_iter().find_map(|(_, at)| {
                let State::Waiting(w) = self.threads[&at].state.clone() else { return None };
                Some((at, self.take(at, &w.objects, w.all)?))
            });
            let Some((at, result)) = released else { return };
            self.go_on(at, result, boost);
        }
    }

    /// Set the state of an object and return the one it had.
    pub fn signal(&mut self, object: u32, state: u32) -> u32 {
        self.signal_with(object, state, 1)
    }

    /// The same, with how much higher the threads rank that waited for it.
    pub fn signal_with(&mut self, object: u32, state: u32, boost: i32) -> u32 {
        let old = self.r32(object + 4);
        self.w32(object + 4, state);
        if state as i32 > 0 {
            self.signalled(object, boost);
        }
        old
    }

    // ---- what programs do to threads -------------------------------------

    pub fn suspend(&mut self, at: u32) -> Option<u32> {
        let t = self.thread(at)?;
        let (old, cpu) = (t.suspended, t.cpu);
        t.suspended += 1;
        self.stir(cpu);
        Some(old)
    }

    pub fn resume(&mut self, at: u32) -> Option<u32> {
        let t = self.thread(at)?;
        let (old, cpu) = (t.suspended, t.cpu);
        t.suspended = old.saturating_sub(1);
        self.stir(cpu);
        Some(old)
    }

    /// Set the priority relative to the class. Returns the one it had.
    pub fn set_offset(&mut self, at: u32, offset: i32) -> Option<i32> {
        let t = self.thread_or_ended(at)?;
        let (old, cpu) = (std::mem::replace(&mut t.offset, offset), t.cpu);
        t.rate();
        self.show_priority(at);
        self.stir(cpu);
        Some(old)
    }

    pub fn offset(&mut self, at: u32) -> Option<i32> {
        self.thread_or_ended(at).map(|t| t.offset)
    }

    /// Set the priority itself. Returns the one it had.
    pub fn set_priority(&mut self, at: u32, priority: i32) -> Option<i32> {
        let t = self.thread_or_ended(at)?;
        let (old, cpu) = (std::mem::replace(&mut t.priority, priority.clamp(0, 31)), t.cpu);
        self.show_priority(at);
        self.stir(cpu);
        Some(old)
    }

    /// Have a system thread rank with those of the title, or not.
    pub fn set_class(&mut self, at: u32, title: bool) -> bool {
        let Some(t) = self.thread_or_ended(at) else { return false };
        let old = std::mem::replace(&mut t.class, if title { TITLE } else { SYSTEM });
        let cpu = t.cpu;
        t.rate();
        self.show_priority(at);
        self.stir(cpu);
        old == TITLE
    }

    /// Move a thread to the first processor in `mask`. Returns the mask it had.
    pub fn set_affinity(&mut self, at: u32, mask: u32) -> Option<u32> {
        let cpus = self.cpus.len() as u32;
        let t = self.thread_or_ended(at)?;
        let old = t.cpu;
        let to = mask.trailing_zeros();
        if to < cpus {
            t.cpu = to as usize;
            self.w8(at + kthread::NUMBER, to as u8);
            self.stir(old);
            self.stir(to as usize);
        }
        Some(1 << old)
    }

    /// End the thread that called.
    pub fn end_thread(&mut self, code: u32) {
        let at = self.current();
        self.me().state = State::Ended;
        self.w32(at + kthread::EXIT_CODE, code);
        self.signal(at, 1);
        self.stir(self.here());
    }

    /// End the threads of the title's process, except those that hold a lock
    /// or are in the middle of an interrupt. Returns whether none is left.
    pub(crate) fn end_title_threads(&mut self) -> bool {
        let me = self.current();
        let mut left = false;
        for at in self.threads.values().filter(|t| t.is_titles && t.at != me).map(|t| t.at).collect::<Vec<_>>() {
            let cpu = self.cpus.iter().position(|c| c.thread == at);
            let busy = cpu.is_some_and(|cpu| self.level(cpu) >= DISPATCH || !self.may_interrupt(cpu));
            let critical = self.r32(at + kthread::CRITICAL) != 0;
            if busy || critical {
                left = true;
                continue;
            }
            self.change_state(at, State::Ended);
            self.apcs_due.retain(|&t| t != at);
            self.signal(at, 1);
            match cpu {
                // It goes when another thread has taken its place.
                Some(cpu) => self.stir(cpu),
                None => self.bury(at),
            }
        }
        !left
    }

    // ---- calling programs ------------------------------------------------

    /// Call a program's function on this processor, on top of what runs there.
    pub(crate) fn call(&mut self, pc: u32, args: &[u32], after: After) {
        self.call_on(self.here(), pc, args, None, after);
    }

    /// `deferred` tells for a deferred call whether it is the system's.
    fn call_on(&mut self, cpu: usize, pc: u32, args: &[u32], deferred: Option<bool>, after: After) {
        self.store(cpu);
        let (at, level, fresh) = (self.cpus[cpu].thread, self.level(cpu), self.cpus[cpu].deferred_stack);
        let lr = self.call_return as u64;
        let t = self.threads.get_mut(&at).unwrap();
        let mut c = t.context.clone();
        // Leaves of the call tree use memory below their stack pointer.
        c.gpr[1] = if deferred.is_some() { fresh as u64 } else { (c.gpr[1] & 0xFFFF_FFF0) - 0x200 };
        args.iter().enumerate().for_each(|(i, &a)| c.gpr[3 + i] = a as u64);
        (c.pc, c.lr, c.msr) = (pc as u64, lr, MODE);
        t.frames.push(Frame { context: std::mem::replace(&mut t.context, c), level, system: t.system, after });
        t.system = deferred.unwrap_or(t.system);
        self.load(cpu, at);
        if deferred.is_some() {
            self.set_level(cpu, DISPATCH);
        }
    }

    /// A function that the kernel called has returned.
    pub(crate) fn returned(&mut self) {
        let (cpu, value) = (self.here(), self.machine.cpu().gpr[3] as u32);
        let at = self.cpus[cpu].thread;
        let t = self.me();
        let Some(frame) = t.frames.pop() else { return };
        (t.context, t.system) = (frame.context, frame.system);
        self.load(cpu, at);
        self.set_level(cpu, frame.level);
        frame.after.go(self, value);
    }

    /// A processor's interrupt request level.
    fn level(&self, cpu: usize) -> u8 {
        self.machine.soc.ram[self.cpus[cpu].level_at]
    }

    fn set_level(&mut self, cpu: usize, level: u8) {
        self.w8(self.cpus[cpu].block + pcr::LEVEL, level);
    }

    /// Have programs that lower the level call the kernel if something was put
    /// off because of that.
    pub(crate) fn show_pending(&mut self) {
        for cpu in 0..self.cpus.len() {
            let c = &self.cpus[cpu];
            let pending = c.stir || !c.deferred.is_empty() || self.apcs_due.contains(&c.thread);
            let news = [pending, pending || c.others];
            if news != c.shown {
                self.cpus[cpu].shown = news;
                let block = self.cpus[cpu].block;
                self.w32(block + pcr::PENDING, news[0] as u32);
                self.w32(block + pcr::OTHERS, news[1] as u32);
            }
        }
    }

    fn call_deferred(&mut self, cpu: usize, call: Deferred) {
        let (pc, args, system, after) = match call {
            Deferred::Object { at, system } => {
                let args = vec![at, self.r32(at + 0x10), self.r32(at + 0x14), self.r32(at + 0x18)];
                (self.r32(at + 0xC), args, system, After::Nothing)
            }
            Deferred::Call { pc, args, system, after } => (pc, args, system, after),
        };
        self.call_on(cpu, pc, &args, Some(system), after);
    }

    /// Put a call for this processor in line.
    pub(crate) fn defer(&mut self, pc: u32, args: &[u32], system: bool, after: After) {
        let here = self.here();
        self.cpus[here].deferred.push_back(Deferred::Call { pc, args: args.into(), system, after });
    }

    /// Put a program's deferred call in line. False if it already is.
    pub fn queue_dpc(&mut self, dpc: u32, args: [u32; 2], system: bool) -> bool {
        if self.cpus.iter().any(|c| c.deferred.iter().any(|d| d.is_object(dpc))) {
            return false;
        }
        // The second byte is the processor it is for, plus one, if it matters.
        let cpu = (self.r8(dpc + 2) as usize).checked_sub(1).filter(|&c| c < self.cpus.len()).unwrap_or(self.here());
        self.words(dpc + 0x14, &args);
        self.cpus[cpu].deferred.push_back(Deferred::Object { at: dpc, system });
        true
    }

    pub fn unqueue_dpc(&mut self, dpc: u32) -> bool {
        self.cpus.iter_mut().any(|c| c.deferred.iter().position(|d| d.is_object(dpc)).and_then(|i| c.deferred.remove(i)).is_some())
    }

    /// Forget the deferred calls of the title, which ends.
    pub(crate) fn forget_deferred(&mut self) {
        for cpu in 0..self.cpus.len() {
            let mut all = std::mem::take(&mut self.cpus[cpu].deferred);
            all.retain(|d| match d {
                Deferred::Object { at, .. } => !self.is_titles(*at),
                Deferred::Call { system, .. } => *system,
            });
            self.cpus[cpu].deferred = all;
        }
    }

    /// Run a call that was put in line for the thread on a processor.
    fn call_apc(&mut self, cpu: usize, apc: Apc) {
        if apc.at != 0 {
            self.w8(apc.at + apc::QUEUED, 0);
        }
        self.call_on(cpu, apc.pc, &apc.args, None, After::Nothing);
    }

    /// The thread that waits longest for an object.
    pub fn next_waiter(&self, object: u32) -> Option<u32> {
        let waiting = self.threads.values().filter_map(|t| match &t.state {
            State::Waiting(w) if w.objects.contains(&object) => Some((w.since, t.at)),
            _ => None,
        });
        waiting.min().map(|(_, at)| at)
    }

    /// Set what a call returns that has begun others, or not: with `depth`
    /// calls in progress before it.
    pub(crate) fn set_result(&mut self, cpu: usize, depth: usize, value: u64) {
        let at = self.cpus[cpu].thread;
        match self.threads.get_mut(&at).unwrap().frames.get_mut(depth) {
            Some(f) => f.context.gpr[3] = value,
            None => self.machine.cpus[cpu].gpr[3] = value,
        }
    }

    pub(crate) fn depth(&mut self) -> usize {
        self.me().frames.len()
    }

    /// Put a call in line for a thread, and end its wait if it allows that.
    pub fn queue_apc(&mut self, thread: u32, apc: Apc) -> bool {
        let Some(t) = self.thread(thread) else { return false };
        t.apcs.push_back(apc);
        if matches!(&t.state, State::Waiting(w) if w.alertable) {
            self.apcs_due.push(thread);
            self.go_on(thread, status::USER_APC, 0);
        }
        true
    }

    /// Make the calls that ended a wait, before its thread sees that.
    pub(crate) fn deliver_apcs(&mut self) {
        for cpu in 0..self.cpus.len() {
            let at = self.cpus[cpu].thread;
            if let Some(i) = self.apcs_due.iter().position(|&t| t == at)
                && self.level(cpu) < DISPATCH
                && let Some(apc) = self.threads.get_mut(&at).and_then(|t| t.apcs.pop_front())
            {
                self.apcs_due.remove(i);
                self.call_apc(cpu, apc);
            }
        }
    }

    // ---- timers ----------------------------------------------------------

    fn expire(&mut self, at: u32) {
        let now = self.now();
        let t = self.timers.get_mut(&at).unwrap();
        let (call, system) = (t.call, t.system);
        if t.period == 0 {
            self.timers.remove(&at);
        } else {
            t.due = (t.due + t.period).max(now + 1);
            let due = t.due;
            self.w64(at + 0x10, due);
        }
        self.w32(at + 4, 1);
        let dpc = self.r32(at + 0x20);
        let time = now + self.epoch;
        let time = [(time >> 32) as u32, time as u32];
        if dpc != 0 {
            self.queue_dpc(dpc, time, system);
        }
        if let Some((thread, pc, context)) = call {
            // The low half comes first here, unlike in a deferred call.
            self.queue_apc(thread, Apc { at: 0, pc, args: [context, time[1], time[0]] });
        }
        self.signalled(at, 0);
    }

    /// Set a timer that goes off once, or every `period` milliseconds. Returns
    /// whether it was set before.
    /// `call` is a function to call on a thread each time, with an argument.
    pub fn set_timer(&mut self, at: u32, due: i64, period: u32, dpc: u32, call: Option<(u32, u32, u32)>) -> bool {
        let when = self.when(due);
        self.w32(at + 4, 0);
        self.w64(at + 0x10, when);
        self.w32(at + 0x20, dpc);
        self.w32(at + 0x24, period);
        let system = self.me().system;
        let old = self.timers.insert(at, Timer { due: when, period: period as u64 * 10_000, call, system });
        if when <= self.now() {
            self.expire(at);
        }
        old.is_some()
    }

    /// What every thread is doing, for a report.
    pub fn list_threads(&mut self) -> String {
        let mut out = String::new();
        for (i, c) in self.cpus.iter().enumerate() {
            let r = &self.machine.cpus[i];
            out +=
                &format!("cpu {i}: thread {:x} level {} pc {:x} running {}\n", self.threads[&c.thread].id, self.level(i), r.pc, r.running);
        }
        for t in self.threads.values().filter(|t| !t.is_idle()) {
            let c = &t.context;
            out += &format!(
                "thread {:x} cpu {} priority {} suspended {} pc {:x} lr {:x} stack {:x} {:x?}\n",
                t.id,
                t.cpu,
                t.rank(),
                t.suspended,
                c.pc,
                c.lr,
                c.gpr[1] as u32,
                t.state
            );
        }
        out
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Timer {
    due: u64,
    period: u64,
    call: Option<(u32, u32, u32)>,
    system: bool,
}

xe_state::state!(Timer { due, period, call, system });

/// How [`pcr::WHOSE`] says it.
fn whose(system: bool) -> u32 {
    1 + system as u32
}

fn stack_area(system: bool) -> Area {
    if system { Area { page: 0x1000, ..memory::SYSTEM_SMALL } } else { memory::TITLE_STACKS }
}

fn registers(c: &xe_cpu::Thread) -> Context {
    let (gpr, fpr, vr) = (c.gpr, c.fpr, c.vr);
    Context { gpr, fpr, vr, lr: c.lr, ctr: c.ctr, cr: c.cr, xer: c.xer, fpscr: c.fpscr, vscr: c.vscr, msr: c.msr, pc: c.pc }
}

fn set_registers(c: &mut xe_cpu::Thread, r: &Context) {
    (c.gpr, c.fpr, c.vr) = (r.gpr, r.fpr, r.vr);
    (c.lr, c.ctr, c.cr, c.xer) = (r.lr, r.ctr, r.cr, r.xer);
    (c.fpscr, c.vscr, c.msr, c.pc) = (r.fpscr, r.vscr, r.msr, r.pc);
    c.reservation = None;
}
