//! Errors that programs handle themselves (`__try` in C, `catch` in C++).
//!
//! It goes as in Windows NT, in two passes. The first asks the functions on the
//! stack, from the last one called on, whether one of them handles the error.
//! The one that does begins the second, which leaves all functions called after
//! it, and each of them can tidy up first.
//!
//! A program's table of functions, and what is in front of those that have a
//! handler, are described by Microsoft ("PE Format" on `.pdata`, "PDATA
//! Structures"). What a handler gets, the layout of [`context`] and the numbers
//! of the errors were observed: small programs of our own ran on the real kernel.

use std::collections::BTreeMap;

use xe_cpu::Insn;
use xe_cpu::state::Xer;

use crate::after::After;
use crate::kernel::{Kernel, NO_VARIABLES};
use crate::memory::PAGE;
use crate::prologue::{self, Register};
use crate::threads::{DISPATCH, pcr};
use crate::xex::{Xex, word};

#[cfg(test)]
mod tests;

/// Numbers of errors.
pub mod code {
    pub const ACCESS_VIOLATION: u32 = 0xC000_0005;
    pub const ILLEGAL_INSTRUCTION: u32 = 0xC000_001D;
    pub const NOT_CONTINUABLE: u32 = 0xC000_0025;
    pub const UNWIND: u32 = 0xC000_0027;
    pub const OUT_OF_BOUNDS: u32 = 0xC000_008C;
    pub const DIVISION_BY_ZERO: u32 = 0xC000_0094;
    pub const OVERFLOW: u32 = 0xC000_0095;
    pub const ASSERTION: u32 = 0xC000_0420;
}

/// Offsets in an `EXCEPTION_RECORD`, and its size.
pub mod record {
    pub const FLAGS: u32 = 4;
    pub const ADDRESS: u32 = 0xC;
    pub const ARGUMENTS: u32 = 0x14;
    pub const SIZE: u32 = 0x50;
}

/// Bits of its flags.
pub mod flags {
    /// The program cannot go on where it was.
    pub const FINAL: u32 = 1;
    /// This is the second pass.
    pub const UNWINDING: u32 = 2;
    /// A handler of another error has an error itself.
    pub const NESTED: u32 = 0x10;
    /// The program goes on in this function.
    pub const TARGET: u32 = 0x20;
    /// Another second pass was in this function when the error came.
    pub const COLLIDED: u32 = 0x40;
}

/// What a handler answers.
pub mod answer {
    pub const GO_ON: u32 = 0;
    pub const SEARCH: u32 = 1;
}

/// Offsets in what a handler is told about the function: an address in it, its
/// entry in the table, its frame and the registers.
pub mod dispatch {
    pub const PC: u32 = 0;
    pub const ENTRY: u32 = 4;
    /// Ours, behind the real ones: how many parts of the function are done.
    pub const DONE: u32 = 0x10;
    /// Ours too: room for what a filter gets.
    pub const POINTERS: u32 = 0x18;
    pub const SIZE: u32 = 0x20;
}

/// Offsets in a `CONTEXT`.
pub mod context {
    /// Followed by the MSR, the place and the link.
    pub const FLAGS: u32 = 0;
    pub const PC: u32 = 8;
    pub const LINK: u32 = 0xC;
    pub const CTR: u32 = 0x10;
    pub const GENERAL: u32 = 0x18;
    pub const CONDITIONS: u32 = 0x118;
    pub const FPSCR: u32 = 0x120;
    pub const FRACTIONS: u32 = 0x128;
    pub const VSCR: u32 = 0x230;
    pub const VECTORS: u32 = 0x240;
    pub const SIZE: u32 = 0xA40;
    /// That all registers are there.
    pub const ALL: u32 = 0x17;
}

/// Leaves of the call tree use memory below their stack pointer.
const BELOW: u32 = 0x200;
/// So many handlers may be at work inside each other. More only happen when
/// one of them always has an error.
const DEEPEST: usize = 24;

/// What a program sees of a processor.
#[derive(Clone)]
pub struct Registers {
    gpr: [u64; 32],
    fpr: [u64; 32],
    vr: [u128; 128],
    lr: u64,
    ctr: u64,
    cr: u32,
    xer: u32,
    fpscr: u32,
    vscr: u32,
    pub pc: u32,
}

xe_state::state!(Registers { gpr, fpr, vr, lr, ctr, cr, xer, fpscr, vscr, pc });

impl Default for Registers {
    fn default() -> Self {
        Registers { gpr: [0; 32], fpr: [0; 32], vr: [0; 128], lr: 0, ctr: 0, cr: 0, xer: 0, fpscr: 0, vscr: 0, pc: 0 }
    }
}

/// A function on the stack.
#[derive(Clone, Default)]
struct Place {
    registers: Registers,
    /// Whether it is at this instruction. Otherwise it has called another
    /// function, which returns there.
    exact: bool,
    /// How many calls by the kernel its thread is in.
    depth: usize,
    /// How many parts of it have been left already.
    done: u32,
    collided: bool,
}

xe_state::state!(Place { registers, exact, depth, done, collided });

/// A handler at work.
#[derive(Default)]
pub(crate) struct Handling {
    id: u64,
    /// How many calls by the kernel its thread was in before.
    depth: usize,
    /// The frame of the function it handles something for.
    frame: u32,
    /// Who comes next on the stack.
    from: Place,
    /// What the handler was told, if its function is being left.
    told: Option<u32>,
}

xe_state::state!(Handling { id, depth, frame, from, told });

/// By the number of the thread.
#[derive(Default)]
pub(crate) struct Errors {
    handling: BTreeMap<u32, Vec<Handling>>,
    ids: u64,
}

xe_state::state!(Errors { handling, ids });

/// An error that looks for its handler.
#[derive(Default)]
pub(crate) struct Search {
    start: Place,
    at: Place,
    room: Room,
    record: u32,
    /// Up to this frame it is in the middle of handling another one.
    nested: Option<u32>,
    /// What to say if nobody handles it.
    why: String,
}

xe_state::state!(Search { start, at, room, record, nested, why });

/// Leaving functions until one of them goes on.
#[derive(Default)]
struct Leaving {
    at: Place,
    room: Room,
    record: u32,
    flags: u32,
    frame: u32,
    pc: u32,
    value: u64,
}

xe_state::state!(Leaving { at, room, record, flags, frame, pc, value });

/// While a function's handler is called to leave it.
#[derive(Default)]
pub(crate) struct Left {
    leaving: Leaving,
    /// Who comes after it.
    next: Place,
    is_target: bool,
}

xe_state::state!(Left { leaving, next, is_target });

/// Memory on the thread's stack for what handlers are given.
#[derive(Clone, Copy, Default)]
struct Room {
    context: u32,
    dispatch: u32,
    record: u32,
}

xe_state::state!(Room { context, dispatch, record });

/// A function as the program's table has it.
struct Function {
    start: u32,
    /// Where the instructions end that set up its frame.
    ready: u32,
    entry: u32,
    handler: Option<u32>,
}

impl Xex {
    /// Where the table of functions is, and how many it has.
    fn functions(&self) -> Option<(u32, u32)> {
        const PE: usize = 0x3C;
        // The fourth of the pairs that follow the header.
        const TABLE: usize = 0x78 + 3 * 8;
        let little = |at: usize| word(&self.image, at).ok().map(u32::swap_bytes);
        let table = (little(PE)? as usize).checked_add(TABLE)?;
        Some((little(table)?, little(table + 4)? / 8))
    }

    fn function(&self, pc: u32) -> Option<Function> {
        const PROLOGUE: u32 = 0xFF;
        const HAS_HANDLER: u32 = 1 << 31;
        let at = |ea: u32| word(&self.image, ea.wrapping_sub(self.base) as usize).ok();
        let (table, count) = self.functions()?;
        let entry = |i: u32| self.base.checked_add(table)?.checked_add(8 * i);
        let (mut low, mut high) = (0, count.min(self.image.len() as u32 / 8));
        while low < high {
            let middle = (low + high) / 2;
            if at(entry(middle)?)? <= pc { low = middle + 1 } else { high = middle }
        }
        let entry = entry(low.checked_sub(1)?)?;
        let (start, info) = (at(entry)?, at(entry + 4)?);
        let size = 4 * (info >> 8 & 0x3F_FFFF);
        if pc - start >= size {
            return None;
        }
        let handler = (info & HAS_HANDLER != 0).then(|| at(start.wrapping_sub(8))).flatten().filter(|&h| h != 0);
        Some(Function { start, ready: start + 4 * (info & PROLOGUE), entry, handler })
    }
}

impl Kernel {
    /// What the program that runs on this processor has in its registers.
    pub fn registers(&self) -> Registers {
        let c = self.machine.cpu();
        let (gpr, fpr, vr, xer) = (c.gpr, c.fpr, c.vr, c.xer.to_u64() as u32);
        Registers { gpr, fpr, vr, lr: c.lr, ctr: c.ctr, cr: c.cr, xer, fpscr: c.fpscr, vscr: c.vscr, pc: c.pc as u32 }
    }

    fn set_registers(&mut self, r: &Registers) {
        let c = self.machine.cpu_mut();
        // The processor's own block is always the same.
        let block = c.gpr[13];
        (c.gpr, c.fpr, c.vr) = (r.gpr, r.fpr, r.vr);
        c.gpr[13] = block;
        (c.lr, c.ctr, c.cr, c.xer) = (r.lr, r.ctr, r.cr, Xer::from_u64(r.xer as u64));
        (c.fpscr, c.vscr, c.pc) = (r.fpscr, r.vscr, r.pc as u64 & !3);
        c.reservation = None;
    }

    pub fn write_context(&mut self, at: u32, r: &Registers) {
        let msr = self.machine.cpu().msr as u32;
        self.words(at + context::FLAGS, &[context::ALL, msr, r.pc, r.lr as u32]);
        self.w64(at + context::CTR, r.ctr);
        let long = |all: &[u64]| all.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>();
        self.write(at + context::GENERAL, &long(&r.gpr));
        self.words(at + context::CONDITIONS, &[r.cr, r.xer]);
        self.w64(at + context::FPSCR, r.fpscr as u64);
        self.write(at + context::FRACTIONS, &long(&r.fpr));
        self.write(at + context::VSCR, &(r.vscr as u128).to_be_bytes());
        let vectors: Vec<u8> = r.vr.iter().flat_map(|v| v.to_be_bytes()).collect();
        self.write(at + context::VECTORS, &vectors);
    }

    fn read_context(&mut self, at: u32) -> Registers {
        let mut long = |at: u32| std::array::from_fn(|i| self.r64(at + 8 * i as u32));
        let (gpr, fpr) = (long(at + context::GENERAL), long(at + context::FRACTIONS));
        let vr = std::array::from_fn(|i| {
            let at = at + context::VECTORS + 16 * i as u32;
            (self.r64(at) as u128) << 64 | self.r64(at + 8) as u128
        });
        let [pc, lr, cr, xer] = [context::PC, context::LINK, context::CONDITIONS, context::CONDITIONS + 4].map(|o| self.r32(at + o));
        let (ctr, fpscr) = (self.r64(at + context::CTR), self.r64(at + context::FPSCR) as u32);
        let vscr = self.r32(at + context::VSCR + 0xC);
        Registers { gpr, fpr, vr, lr: lr as u64, ctr, cr, xer, fpscr, vscr, pc }
    }

    fn function(&self, pc: u32) -> Option<Function> {
        self.modules.iter().find(|m| pc.wrapping_sub(m.base) < m.size)?.xex.function(pc)
    }

    /// An instruction of a program. None if nothing is there.
    fn instruction(&mut self, at: u32) -> Option<u32> {
        self.memory.translate(at)?;
        Some(self.r32(at))
    }

    /// Whether a piece of memory is there.
    fn is_there(&self, at: u32, size: u32) -> bool {
        let pages = (at / PAGE..=at.saturating_add(size - 1) / PAGE).map(|p| p * PAGE);
        pages.into_iter().all(|p| self.memory.translate(p).is_some_and(|(pa, _)| pa < 0x2000_0000))
    }

    /// Room on the stack of the thread that runs, which its registers then
    /// leave free.
    fn stack_room(&mut self) -> Option<Room> {
        const ALL: u32 = context::SIZE + record::SIZE + dispatch::SIZE;
        let sp = self.machine.cpu().gpr[1] as u32;
        let at = sp.checked_sub(BELOW + ALL)? & !0xF;
        self.is_there(at, ALL).then_some(())?;
        // The first word of a frame leads to the one before.
        let bottom = at.checked_sub(0x80)?;
        self.is_there(bottom, 0x80).then_some(())?;
        self.w32(bottom, sp);
        self.machine.cpu_mut().gpr[1] = bottom as u64;
        Some(Room { context: at, dispatch: at + context::SIZE, record: at + context::SIZE + dispatch::SIZE })
    }

    fn current_place(&mut self, exact: bool) -> Place {
        Place { registers: self.registers(), exact, depth: self.depth(), done: 0, collided: false }
    }

    /// The function that called the one at `p`, with the registers as they
    /// were for it. Its stack pointer then is where the called one's frame
    /// begins.
    fn caller(&mut self, p: &Place, f: Option<&Function>) -> Option<Place> {
        let mut r = p.registers.clone();
        let sp = r.gpr[1] as u32;
        let Some(f) = f else {
            // One that is in no table calls nobody and keeps no registers.
            let to = r.lr as u32 & !3;
            r.pc = to;
            return (to != p.registers.pc || p.exact).then_some(Place { registers: r, exact: false, done: 0, collided: false, ..*p });
        };
        let end = r.pc.min(f.ready);
        let start = prologue::follow(&mut |at| self.instruction(at), f.start, end)?;
        let frame = if start.framed { self.instruction(sp)? } else { sp };
        // Who has called another function has a frame. A damaged stack could
        // otherwise lead back to where it was.
        if frame < sp || frame == sp && !p.exact || !frame.is_multiple_of(8) {
            return None;
        }
        for s in &start.saved {
            let at = frame.wrapping_add_signed(s.at);
            if !self.is_there(at, 16) {
                return None;
            }
            let value = if s.half { self.r32(at) as u64 } else { self.r64(at) };
            match s.register {
                Register::General(n) => r.gpr[n as usize] = value,
                Register::Fraction(n) => r.fpr[n as usize] = value,
                Register::Vector(n) => {
                    let at = at & !0xF;
                    r.vr[n as usize] = (self.r64(at) as u128) << 64 | self.r64(at + 8) as u128;
                }
                Register::Link => r.lr = value,
                Register::Conditions => r.cr = value as u32,
            }
        }
        r.gpr[1] = frame as u64;
        r.pc = r.lr as u32 & !3;
        Some(Place { registers: r, exact: false, done: 0, collided: false, ..*p })
    }

    /// If `p` is where a handler returns to the kernel: who comes next, and the
    /// frame that is being handled there.
    fn past_handler(&mut self, p: &Place) -> Option<(Place, u32)> {
        let me = self.me().id;
        let all = self.errors.handling.get(&me)?;
        let h = all.iter().rfind(|h| h.depth + 1 == p.depth)?;
        let (mut from, told) = (h.from.clone(), h.told);
        let nested = all.iter().filter(|h| h.depth >= from.depth).map(|h| h.frame).max()?;
        if let Some(told) = told {
            (from.done, from.collided) = (self.r32(told + dispatch::DONE), true);
        }
        Some((from, nested))
    }

    /// Call a handler, or a part of one. `after` gets its answer, unless the
    /// program goes on elsewhere by then.
    fn call_handler(&mut self, pc: u32, args: &[u32], frame: u32, from: Place, told: Option<u32>, after: After) {
        let (me, depth) = (self.me().id, self.depth());
        // Threads can end inside a handler.
        self.errors.handling.retain(|&id, _| self.threads.values().any(|t| t.id == id));
        self.errors.ids += 1;
        let id = self.errors.ids;
        self.errors.handling.entry(me).or_default().push(Handling { id, depth, frame, from, told });
        self.call(pc, args, After::Handled { thread: me, id, then: Box::new(after) });
        // Filters and the like find their function's variables with this.
        self.machine.cpu_mut().gpr[12] = frame as u64;
    }

    /// Forget a handler that is over. Returns whether it still was at work.
    pub(crate) fn end_handler(&mut self, thread: u32, id: u64) -> bool {
        let Some(all) = self.errors.handling.get_mut(&thread) else { return false };
        let before = all.len();
        all.retain(|h| h.id != id);
        let was_there = all.len() < before;
        if all.is_empty() {
            self.errors.handling.remove(&thread);
        }
        was_there
    }

    /// Have the thread go on at a place, and forget the kernel's calls that it
    /// was in since.
    fn go_on_at(&mut self, depth: usize, r: &Registers) {
        let me = self.me().id;
        if let Some(all) = self.errors.handling.get_mut(&me) {
            all.retain(|h| h.depth < depth);
        }
        while self.depth() > depth {
            self.returned();
        }
        self.set_registers(r);
    }

    /// Whether errors of what runs now can be handled. While it holds off other
    /// threads they cannot, and what no thread runs has nobody to ask.
    fn can_handle(&mut self) -> bool {
        let block = self.cpus[self.here()].block;
        self.me().priority >= 0 && self.r8(block + pcr::LEVEL) < DISPATCH
    }

    /// The program that runs has an error at its current instruction. Returns
    /// whether something may handle it. If then nothing does, the machine stops
    /// with `why`.
    pub fn fails(&mut self, code: u32, args: &[u32], why: String) -> bool {
        let start = self.current_place(true);
        if !self.can_handle() {
            return false;
        }
        let Some(room) = self.stack_room() else { return false };
        let pc = start.registers.pc;
        self.write_record(room.record, [code, 0, 0, pc], args);
        self.search_from(start, room, room.record, why)
    }

    /// The same for an error that a program tells of itself.
    pub fn raise(&mut self, record: u32, why: String) -> bool {
        let start = self.current_place(false);
        if !self.can_handle() {
            return false;
        }
        let Some(room) = self.stack_room() else { return false };
        self.w32(record + record::ADDRESS, start.registers.pc);
        self.search_from(start, room, record, why)
    }

    fn write_record(&mut self, at: u32, head: [u32; 4], args: &[u32]) {
        self.fill(at, record::SIZE, 0);
        self.words(at, &head);
        self.words(at + 0x10, &[args.len() as u32]);
        self.words(at + record::ARGUMENTS, args);
    }

    fn search_from(&mut self, start: Place, room: Room, record: u32, why: String) -> bool {
        self.write_context(room.context, &start.registers);
        let registers = start.registers.clone();
        let code = self.r32(record);
        let at = self.place(control(&start));
        self.note(format!("a program has error {code:#x} at {at}"));
        let asked = self.search(Box::new(Search { at: start.clone(), start, room, record, nested: None, why }));
        if asked.is_err() {
            self.set_registers(&registers);
        }
        asked.is_ok()
    }

    /// Ask the next function that has a handler. Gives the search back if there
    /// is none.
    fn search(&mut self, mut s: Box<Search>) -> Result<(), Box<Search>> {
        let me = self.me().id;
        if self.errors.handling.get(&me).is_some_and(|all| all.len() >= DEEPEST) {
            return Err(s);
        }
        loop {
            let pc = s.at.registers.pc;
            if pc == self.call_return {
                let Some((next, nested)) = self.past_handler(&s.at) else { return Err(s) };
                (s.at, s.nested) = (next, s.nested.max(Some(nested)));
                continue;
            }
            if pc == self.thread_exit {
                return Err(s);
            }
            let f = self.function(control(&s.at));
            let Some(next) = self.caller(&s.at, f.as_ref()) else { return Err(s) };
            let frame = next.registers.gpr[1] as u32;
            let flags = if s.nested.is_some() { flags::NESTED } else { 0 };
            if s.nested.is_some_and(|n| frame >= n) {
                s.nested = None;
            }
            let here = std::mem::replace(&mut s.at, next);
            let Some((entry, handler)) = f.and_then(|f| Some((f.entry, f.handler?))) else { continue };

            let old = self.r32(s.record + record::FLAGS);
            self.w32(s.record + record::FLAGS, old & flags::FINAL | flags);
            self.fill(s.room.dispatch, dispatch::SIZE, 0);
            self.words(s.room.dispatch, &[control(&here), entry, frame, s.room.context, here.done]);
            let args = [s.record, frame, s.room.context, s.room.dispatch];
            let from = s.start.clone();
            self.call_handler(handler, &args, frame, from, None, After::Searched(s));
            return Ok(());
        }
    }

    pub(crate) fn answered(&mut self, s: Box<Search>, answer: u32) {
        let failed = match answer {
            answer::GO_ON if self.r32(s.record + record::FLAGS) & flags::FINAL != 0 => {
                // That is an error too, and has the first one with it.
                let start = self.current_place(false);
                let why = format!("a program goes on after an error that it cannot go on from: {}", s.why);
                let Some(room) = self.stack_room() else { return self.halt_with(why) };
                let head = [code::NOT_CONTINUABLE, flags::FINAL, s.record, start.registers.pc];
                self.write_record(room.record, head, &[]);
                self.write_context(room.context, &s.start.registers);
                self.search(Box::new(Search { at: s.start.clone(), start: s.start, room, record: room.record, nested: None, why }))
            }
            answer::GO_ON => {
                let r = self.read_context(s.room.context);
                self.go_on_at(s.start.depth, &r);
                return;
            }
            answer::SEARCH => self.search(s),
            n => {
                self.halt_with(format!("a handler answered {n} to an error: {}", s.why));
                return;
            }
        };
        if let Err(s) = failed {
            self.go_on_at(s.start.depth, &s.start.registers);
            self.halt_with(s.why);
        }
    }

    /// Leave all functions up to the one with this frame, and go on in that at
    /// `pc` with `value` as if a call had returned it. The caller does not go
    /// on.
    pub fn unwind(&mut self, frame: u32, pc: u32, record: u32, value: u64) -> Result<(), String> {
        let at = self.current_place(false);
        let room = self.stack_room().ok_or("there is no stack left to leave functions with")?;
        let record = if record != 0 {
            record
        } else {
            self.write_record(room.record, [code::UNWIND, 0, 0, at.registers.pc], &[]);
            room.record
        };
        let flags = self.r32(record + record::FLAGS) & flags::FINAL | flags::UNWINDING;
        self.leave_next(Leaving { at, room, record, flags, frame, pc, value })
    }

    fn leave_next(&mut self, mut l: Leaving) -> Result<(), String> {
        loop {
            let pc = l.at.registers.pc;
            if pc == self.call_return
                && let Some((next, _)) = self.past_handler(&l.at)
            {
                l.at = next;
                continue;
            }
            let f = self.function(control(&l.at));
            let next = if pc == self.call_return || pc == self.thread_exit { None } else { self.caller(&l.at, f.as_ref()) };
            let next = next.ok_or_else(|| format!("no function has the frame {:#x} that a program wants to go on in", l.frame))?;
            let frame = next.registers.gpr[1] as u32;
            let is_target = frame == l.frame && f.is_some();
            let mut r = l.at.registers.clone();
            if is_target {
                (r.pc, r.gpr[3]) = (l.pc, l.value);
            }
            let Some((entry, handler)) = f.and_then(|f| Some((f.entry, f.handler?))) else {
                if is_target {
                    self.go_on_at(l.at.depth, &r);
                    return Ok(());
                }
                l.at = next;
                continue;
            };

            let target = if is_target { flags::TARGET } else { 0 };
            let collided = if l.at.collided { flags::COLLIDED } else { 0 };
            self.w32(l.record + record::FLAGS, l.flags | target | collided);
            self.write_context(l.room.context, &r);
            self.fill(l.room.dispatch, dispatch::SIZE, 0);
            self.words(l.room.dispatch, &[control(&l.at), entry, frame, l.room.context, l.at.done]);
            let args = [l.record, frame, l.room.context, l.room.dispatch];
            let (from, told) = (l.at.clone(), Some(l.room.dispatch));
            self.call_handler(handler, &args, frame, from, told, After::Left(Box::new(Left { leaving: l, next, is_target })));
            return Ok(());
        }
    }

    pub(crate) fn left(&mut self, left: Box<Left>, answer: u32) {
        let Left { leaving: mut l, next, is_target } = *left;
        let result = match answer {
            answer::SEARCH if is_target => {
                let r = self.read_context(l.room.context);
                self.go_on_at(l.at.depth, &r);
                Ok(())
            }
            answer::SEARCH => {
                l.at = next;
                self.leave_next(l)
            }
            n => Err(format!("a handler answered {n} when its function was left")),
        };
        if let Err(why) = result {
            self.halt_with(why);
        }
    }

    /// Call a part of a function that handles an error for it: a filter or what
    /// is after `__finally`. `told` is what its handler was told, if the
    /// function is being left.
    pub(crate) fn call_part(&mut self, pc: u32, argument: u32, frame: u32, told: Option<u32>, after: After) {
        let from = self.current_place(false);
        self.call_handler(pc, &[argument, pc, frame], frame, from, told, after);
    }

    /// The program that runs used an address where nothing is, as `what` tells.
    pub fn lost_address(&mut self, ea: u32, write: bool, what: String) -> Result<(), String> {
        // What is missing there is the kernel's fault and not the program's.
        let missing = ea.checked_sub(NO_VARIABLES).is_some_and(|o| o < 0x40_0000);
        let why = what.lines().next().unwrap_or_default().to_owned();
        let handled = !missing && self.fails(code::ACCESS_VIOLATION, &[write as u32, ea], why);
        if handled { Ok(()) } else { Err(what) }
    }

    /// The processor did not take the instruction at `pc`. Returns whether the
    /// program can handle that. What each one means was observed.
    pub fn bad_instruction(&mut self, pc: u32, trap: bool, illegal: bool, what: &str) -> bool {
        let Some(word) = self.instruction(pc) else { return false };
        let i = Insn(word);
        /// All conditions of a trap, so that it always happens.
        const ALWAYS: usize = 31;
        const ASSERTION: u32 = 0x0FE0_0019;
        let immediate = matches!(i.opcd(), 2 | 3).then(|| i.simm());
        let code = match (i.rt(), immediate) {
            _ if illegal => code::ILLEGAL_INSTRUCTION,
            _ if !trap => return false,
            _ if word == ASSERTION => code::ASSERTION,
            (ALWAYS, _) => {
                // For a debugger. Without one the program goes on.
                self.note(format!("a program trapped for a debugger at {}", self.place(pc)));
                self.machine.cpu_mut().pc += 4;
                return true;
            }
            // Compilers check a divisor and the result like this.
            (6, Some(0)) => code::DIVISION_BY_ZERO,
            (5, Some(-1)) => code::OVERFLOW,
            _ => code::OUT_OF_BOUNDS,
        };
        self.fails(code, &[word], what.to_owned())
    }
}

/// The address that tells where in its function a place is. After a call that
/// can be the start of the next one, so it is the call itself.
fn control(p: &Place) -> u32 {
    if p.exact { p.registers.pc } else { p.registers.pc.wrapping_sub(4) }
}
