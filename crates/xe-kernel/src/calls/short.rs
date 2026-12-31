//! Locks and other short functions, as code for the console's processors.
//!
//! Games call these more often than all others together. The rest of the kernel
//! runs on the host while every processor stands still, which would cost more
//! than what these do. So they only leave their processor where a thread has to
//! wait or another one may have to run: then they go on in the function with the
//! same number elsewhere. What they need to know from the host is in memory
//! already; see [`posted`].
//!
//! The kernel on the host can stop a processor between any two instructions, so
//! nothing here may take part in what it does by more than one store at a time.
//! It ends every reservation: what was looked at since a `lwarx` still holds if
//! the `stwcx.` succeeds.

use std::collections::HashMap;

use xe_cpu::asm::*;

use crate::kernel::{Kernel, TICKS_PER_UNIT, status};
use crate::objects::types;
use crate::threads::{DISPATCH, TLS_SLOTS, kind, kthread, pcr};

/// Offsets in a critical section, behind the event others wait for.
pub(super) mod section {
    /// How often to try before waiting, in units of 256.
    pub const SPINS: u32 = 1;
    pub const COUNT: u32 = 0x10;
    pub const DEPTH: u32 = 0x14;
    pub const OWNER: u32 = 0x18;
}

/// Offsets in what the host keeps up to date at [`Kernel::posted`].
pub(super) mod posted {
    /// Whether xam may give the next picture.
    pub const ROOM: u32 = 0;
    /// The name of the controller, how often its state has changed, and what
    /// that is.
    pub const PAD: u32 = 4;
    pub const CHANGES: u32 = 8;
    pub const STATE: u32 = 0xC;
    /// How often each object is waited for. Several can share a word.
    const WAITS: u32 = 0x4000;
    /// The objects of the title's handles, and then of the system's.
    const HANDLES: u32 = 0x8000;
    pub const SIZE: u32 = 0x1_0000;

    /// Handles are these numbers with one or both of the bits.
    pub const FIRST_HANDLE: u32 = 0xF800_0000;
    pub const HANDLE_BITS: u32 = 0x0200_3FFC;

    pub fn waits(object: u32) -> u32 {
        WAITS + (object >> 2 & 0x3FFC)
    }

    /// None for one that has no room there.
    pub fn handle(handle: u32) -> Option<u32> {
        let n = handle ^ FIRST_HANDLE;
        (n & !HANDLE_BITS == 0).then_some(HANDLES + (n & 0x3FFC | n >> 11 & 0x4000))
    }
}

/// A look at a section takes longer here than on a console. So there are only
/// 2 to the power of this for each of [`section::SPINS`].
const LOOKS: u32 = 3;

const LWSYNC: u32 = 0x7C20_04AC;
/// Tells that a thread only waits for another one (`db16cyc`).
const PAUSE: u32 = 0x7FFF_FB78;
/// The register with a processor's control block.
const BLOCK: u32 = 13;
/// The first arguments. The result is in the first as well.
const A: u32 = 3;
const B: u32 = 4;
const C: u32 = 5;
const D: u32 = 6;
const E: u32 = 7;
/// While a function works on an object: where the handle's entry is, if it has
/// one, and where the object is.
const ENTRY: u32 = 10;
const OBJECT: u32 = 11;

const DELAY: u32 = 0x5A;
const RELEASE_SEMAPHORE: u32 = 0x88;
const SET_EVENT: u32 = 0x9D;
const WAIT: u32 = 0xB0;
const NT_CLEAR_EVENT: u32 = 0xCE;
const NT_RELEASE_SEMAPHORE: u32 = 0xF3;
const NT_SET_EVENT: u32 = 0xF6;
const NT_WAIT: u32 = 0xFD;
const LOWER: u32 = 0xB3;
const YIELD: u32 = 0x101;
const ENTER: u32 = 0x125;
const LEAVE: u32 = 0x130;

type Writer = fn(&mut Code);

const FUNCTIONS: &[(u32, Writer)] = &[
    // KeRaiseIrqlToDpcLevel
    (0x85, |c| {
        c.raise();
        c.go(&[mr(A, 0), blr()]);
    }),
    // KfRaiseIrql
    (0xB2, |c| c.go(&[lbz(0, BLOCK, LEVEL), stb(A, BLOCK, LEVEL), mr(A, 0), blr()])),
    // KfLowerIrql
    (LOWER, |c| c.lower(A)),
    // KfAcquireSpinLock
    (0xB1, |c| {
        c.raise();
        c.acquire();
        c.go(&[mr(A, 0), blr()]);
    }),
    // KfReleaseSpinLock
    (0xB4, |c| {
        c.release();
        c.lower(B);
    }),
    // KeAcquireSpinLockAtRaisedIrql
    (0x4D, |c| {
        c.acquire();
        c.go(&[blr()]);
    }),
    // KeReleaseSpinLockFromRaisedIrql
    (0x89, |c| {
        c.release();
        c.go(&[blr()]);
    }),
    // KeTryToAcquireSpinLockAtRaisedIrql
    (0xAE, |c| {
        let taken = c.label();
        let again = c.here();
        c.go(&[lwarx(12, 0, A), cmplwi(0, 12, 0)]);
        c.jump(bne(0, 0), taken);
        c.go(&[stwcx_(BLOCK, 0, A)]);
        c.jump(bne(0, 0), again);
        c.go(&[isync(), li(A, 1), blr()]);
        c.put(taken);
        c.go(&[li(A, 0), blr()]);
    }),
    // RtlEnterCriticalSection
    (ENTER, |c| {
        let (taken, slow, look) = (c.label(), c.label(), c.label());
        let again = c.here();
        c.enter(taken);
        c.go(&[blr()]);
        c.put(taken);
        c.enter_again(slow);
        c.go(&[blr()]);
        c.put(slow);
        c.go(&[lbz(12, A, section::SPINS as i16), slwi(12, 12, LOOKS), addi(12, 12, 1), mtctr(12)]);
        let last = c.label();
        c.jump(b(0), last);
        c.put(look);
        // Without a pause: time skips ahead for each one if nobody else runs, and
        // others on this processor could wait very long.
        c.go(&[lwz(12, A, COUNT), cmpwi(0, 12, FREE)]);
        c.jump(beq(0, 0), again);
        c.put(last);
        c.jump(bdnz(0), look);
        c.leave(ENTER);
    }),
    // RtlTryEnterCriticalSection
    (0x141, |c| {
        let (taken, others) = (c.label(), c.label());
        c.enter(taken);
        c.go(&[li(A, 1), blr()]);
        c.put(taken);
        c.enter_again(others);
        c.go(&[li(A, 1), blr()]);
        c.put(others);
        c.go(&[li(A, 0), blr()]);
    }),
    // RtlLeaveCriticalSection
    (LEAVE, |c| {
        let (inner, slow, wanted) = (c.label(), c.label(), c.label());
        c.go(&[addi(10, A, COUNT), lwz(11, A, DEPTH), cmpwi(0, 11, 1)]);
        c.jump(bgt(0, 0), inner);
        c.jump(blt(0, 0), slow);
        // Whoever gets it next must not find it owned.
        c.go(&[li(12, 0), stw(12, A, OWNER), stw(12, A, DEPTH), LWSYNC]);
        let again = c.here();
        c.go(&[lwarx(11, 0, 10), cmpwi(0, 11, 0)]);
        c.jump(bne(0, 0), wanted);
        c.go(&[li(12, FREE), stwcx_(12, 0, 10)]);
        c.jump(bne(0, 0), again);
        c.go(&[blr()]);
        c.put(wanted);
        c.go(&[li(12, 1), stw(12, A, DEPTH)]);
        c.put(slow);
        c.leave(LEAVE);
        c.put(inner);
        c.go(&[addi(11, 11, -1), stw(11, A, DEPTH)]);
        c.count(-1);
        c.go(&[blr()]);
    }),
    // NtYieldExecution
    (YIELD, |c| {
        let slow = c.label();
        c.go(&[lwz(12, BLOCK, OTHERS), cmplwi(0, 12, 0)]);
        c.jump(bne(0, 0), slow);
        c.result(status::SUCCESS);
        c.put(slow);
        c.leave(YIELD);
    }),
    // KeDelayExecutionThread(mode, whether calls may come in, time)
    (DELAY, |c| {
        let (slow, now) = (c.label(), c.label());
        c.go(&[lwz(12, BLOCK, OTHERS), or(12, 12, B), cmplwi(0, 12, 0)]);
        c.jump(bne(0, 0), slow);
        c.go(&[cmplwi(0, C, 0)]);
        c.jump(beq(0, 0), now);
        c.go(&[ld(12, C, 0), cmpldi(0, 12, 0)]);
        c.jump(bne(0, 0), slow);
        c.put(now);
        c.result(status::SUCCESS);
        c.put(slow);
        c.leave(DELAY);
    }),
    // KeEnterCriticalRegion
    (0x5F, |c| c.region(1)),
    // KeLeaveCriticalRegion
    (0x7D, |c| c.region(-1)),
    // KeGetCurrentProcessType
    (0x66, |c| c.go(&[lwz(A, BLOCK, pcr::WHOSE as i16), blr()])),
    // KeTlsGetValue
    (0x154, |c| {
        let none = c.label();
        c.slot(none);
        c.go(&[lwz(A, 11, -4), blr()]);
        c.put(none);
        c.go(&[li(A, 0), blr()]);
    }),
    // KeTlsSetValue
    (0x155, |c| {
        let none = c.label();
        c.slot(none);
        c.go(&[stw(B, 11, -4), li(A, 1), blr()]);
        c.put(none);
        c.go(&[li(A, 0), blr()]);
    }),
    // KeSetEvent(event, how much higher who waits ranks then)
    (SET_EVENT, |c| {
        let slow = c.label();
        c.go(&[LWSYNC, mr(OBJECT, A)]);
        let again = c.here();
        c.state();
        c.nobody_waits(slow);
        c.go(&[li(9, 1), stwcx_(9, OBJECT, 0)]);
        c.jump(bne(0, 0), again);
        c.go(&[mr(A, 12), blr()]);
        c.put(slow);
        c.leave(SET_EVENT);
    }),
    // KeResetEvent(event)
    (0x8F, |c| {
        c.go(&[mr(OBJECT, A)]);
        let again = c.here();
        c.state();
        c.go(&[li(9, 0), stwcx_(9, OBJECT, 0)]);
        c.jump(bne(0, 0), again);
        c.go(&[mr(A, 12), blr()]);
    }),
    // NtSetEvent(handle, out: its state before)
    (NT_SET_EVENT, |c| {
        let slow = c.label();
        c.go(&[LWSYNC]);
        let again = c.here();
        c.object(slow);
        c.is_a(&[c.event], slow);
        c.state_by_handle(again);
        c.nobody_waits(slow);
        c.go(&[li(9, 1), stwcx_(9, OBJECT, 0)]);
        c.jump(bne(0, 0), again);
        c.tell_state(B);
        c.put(slow);
        c.leave(NT_SET_EVENT);
    }),
    // NtClearEvent(handle)
    (NT_CLEAR_EVENT, |c| {
        let slow = c.label();
        let again = c.here();
        c.object(slow);
        c.is_a(&[c.event], slow);
        c.state_by_handle(again);
        c.go(&[li(9, 0), stwcx_(9, OBJECT, 0)]);
        c.jump(bne(0, 0), again);
        c.result(status::SUCCESS);
        c.put(slow);
        c.leave(NT_CLEAR_EVENT);
    }),
    // KeReleaseSemaphore(semaphore, how much higher who waits ranks then, count)
    (RELEASE_SEMAPHORE, |c| {
        let slow = c.label();
        c.go(&[LWSYNC, mr(OBJECT, A)]);
        let again = c.here();
        c.state();
        c.add(C, again, slow);
        c.go(&[mr(A, 12), blr()]);
        c.put(slow);
        c.leave(RELEASE_SEMAPHORE);
    }),
    // NtReleaseSemaphore(handle, count, out: its state before)
    (NT_RELEASE_SEMAPHORE, |c| {
        let slow = c.label();
        c.go(&[LWSYNC]);
        let again = c.here();
        c.object(slow);
        c.is_a(&[c.semaphore], slow);
        c.state_by_handle(again);
        c.add(B, again, slow);
        c.tell_state(C);
        c.put(slow);
        c.leave(NT_RELEASE_SEMAPHORE);
    }),
    // KeWaitForSingleObject(object, reason, mode, whether calls may come in,
    // time)
    (WAIT, |c| {
        let slow = c.label();
        c.go(&[mr(OBJECT, A), cmplwi(0, D, 0)]);
        c.jump(bne(0, 0), slow);
        let again = c.here();
        c.state();
        c.take(E, again, slow);
        c.put(slow);
        c.leave(WAIT);
    }),
    // NtWaitForSingleObjectEx(handle, mode, whether calls may come in, time)
    (NT_WAIT, |c| {
        let slow = c.label();
        c.go(&[cmplwi(0, C, 0)]);
        c.jump(bne(0, 0), slow);
        let again = c.here();
        c.object(slow);
        c.is_a(&[c.event, c.semaphore], slow);
        c.state_by_handle(again);
        c.take(D, again, slow);
        c.put(slow);
        c.leave(NT_WAIT);
    }),
    // KeQueryInterruptTime
    (0x82, |c| c.go(&[mftb(A), li(12, TICKS_PER_UNIT as i16), divdu(A, A, 12), blr()])),
    // KeQueryPerformanceFrequency
    (0x83, |c| c.result(FREQUENCY)),
    // VdQuerySystemCommandBuffer
    (0x1C8, |c| {
        c.look();
        c.go(&[lwz(A, 11, posted::ROOM as i16), blr()]);
    }),
    // XVoicedHeadsetPresent: none is plugged in.
    (0x1E1, |c| c.result(0)),
    // XVoicedSubmitPacket. With this bit, unlike the others (observed).
    (0x1E2, |c| c.result(status::DEVICE_NOT_CONNECTED | 1 << 28)),
    // XInputdReadState(controller, out: how often it changed, out: buttons,
    // triggers and sticks, out: always 0)
    (0x1E6, |c| {
        const CHANGES: i16 = posted::CHANGES as i16;
        const STATE: i16 = posted::STATE as i16;
        let done = c.label();
        c.controller();
        let again = c.here();
        c.go(&[lwz(10, 11, CHANGES), stw(10, B, 0)]);
        (0..12).step_by(4).for_each(|i| c.go(&[lwz(12, 11, STATE + i), stw(12, C, i)]));
        // The host may have changed it in between.
        c.go(&[lwz(12, 11, CHANGES), cmplw(0, 12, 10)]);
        c.jump(bne(0, 0), again);
        c.go(&[li(A, 0), cmplwi(0, D, 0)]);
        c.jump(beq(0, 0), done);
        c.go(&[stw(A, D, 0)]);
        c.put(done);
        c.go(&[blr()]);
    }),
    // XInputdWriteState: the motors are not passed on.
    (0x1E7, |c| {
        c.controller();
        c.result(status::SUCCESS);
    }),
    // NicGetLinkState. The lowest bit is for a cable that works. xam waits for
    // as long as the answer is 0.
    (0x208, |c| c.result(0x1_0000)),
];

/// Ticks of the time base per second.
const FREQUENCY: u32 = 50_000_000;

const LEVEL: i16 = pcr::LEVEL as i16;
const OTHERS: i16 = pcr::OTHERS as i16;
const COUNT: i16 = section::COUNT as i16;
const DEPTH: i16 = section::DEPTH as i16;
const OWNER: i16 = section::OWNER as i16;
/// What is in the count of a section that nobody is in.
const FREE: i16 = -1;

/// A function while it is written. It may only change r0, r8 to r12, the count
/// register and the first condition field, besides the result.
struct Code {
    words: Vec<u32>,
    places: Vec<usize>,
    jumps: Vec<(usize, Label)>,
    /// Where it will be, and the first of the stubs that call the kernel.
    at: u32,
    stubs: u32,
    posted: u32,
    /// Types of objects.
    event: u32,
    semaphore: u32,
}

#[derive(Clone, Copy)]
struct Label(usize);

impl Code {
    fn set(&mut self, r: Reg, v: u32) {
        self.go(&[lis(r, (v >> 16) as i16), ori(r, r, v as u16)]);
    }

    fn result(&mut self, v: u32) {
        self.set(A, v);
        // `lis` fills the upper half.
        self.go(&[rldicl(A, A, 0, 32), blr()]);
    }

    /// Find the entry and the object for the handle in the first argument.
    fn object(&mut self, slow: Label) {
        self.set(10, posted::HANDLE_BITS);
        // xoris r12, r3, 0xf800
        self.go(&[0x6C6C_0000 | posted::FIRST_HANDLE >> 16, andc(0, 12, 10), cmplwi(0, 0, 0)]);
        self.jump(bne(0, 0), slow);
        self.go(&[rlwinm(10, 12, 32 - 11, 17, 17), rlwinm(12, 12, 0, 18, 29), or(12, 12, 10)]);
        self.set(10, self.posted + posted::handle(posted::FIRST_HANDLE).unwrap());
        self.go(&[add(ENTRY, 10, 12), lwz(OBJECT, ENTRY, 0), cmplwi(0, OBJECT, 0)]);
        self.jump(beq(0, 0), slow);
    }

    /// Leave unless the object has one of these types.
    fn is_a(&mut self, types: &[u32], slow: Label) {
        const TYPE: i16 = -8;
        let right = self.label();
        self.go(&[lwz(12, OBJECT, TYPE)]);
        for &t in types {
            self.set(0, t);
            self.go(&[cmplw(0, 12, 0)]);
            self.jump(beq(0, 0), right);
        }
        self.jump(b(0), slow);
        self.put(right);
    }

    /// Reserve the object's state and get it to r12. r0 is its offset from then
    /// on.
    fn state(&mut self) {
        self.go(&[li(0, 4), lwarx(12, OBJECT, 0)]);
    }

    /// The same if the handle is still for this object, so that the memory
    /// cannot have become something else.
    fn state_by_handle(&mut self, again: Label) {
        self.state();
        self.go(&[lwz(9, ENTRY, 0), cmplw(0, 9, OBJECT)]);
        self.jump(bne(0, 0), again);
    }

    fn nobody_waits(&mut self, slow: Label) {
        self.go(&[rlwinm(9, OBJECT, 32 - 2, 18, 29)]);
        self.set(8, self.posted + posted::waits(0));
        self.go(&[lwzx(9, 9, 8), cmplwi(0, 9, 0)]);
        self.jump(bne(0, 0), slow);
    }

    /// Return, with what the state was at the address in `to` if there is one.
    fn tell_state(&mut self, to: Reg) {
        let done = self.label();
        self.go(&[cmplwi(0, to, 0)]);
        self.jump(beq(0, 0), done);
        self.go(&[stw(12, to, 0)]);
        self.put(done);
        self.result(status::SUCCESS);
    }

    /// Add to a semaphore if it stays within its limit.
    fn add(&mut self, count: Reg, again: Label, slow: Label) {
        const LIMIT: i16 = 0x10;
        self.nobody_waits(slow);
        self.go(&[cmpwi(0, count, 0)]);
        self.jump(ble(0), slow);
        self.go(&[add(8, 12, count), lwz(9, OBJECT, LIMIT), cmplw(0, 8, 9)]);
        self.jump(bgt(0, 0), slow);
        self.go(&[cmplw(0, 8, 12)]);
        self.jump(blt(0, 0), slow);
        self.go(&[stwcx_(8, OBJECT, 0)]);
        self.jump(bne(0, 0), again);
    }

    /// Do what a wait does that is over at once, and return. `time` has the
    /// address of how long it may take.
    fn take(&mut self, time: Reg, again: Label, slow: Label) {
        let (nothing, change, done) = (self.label(), self.label(), self.label());
        self.go(&[cmpwi(0, 12, 0)]);
        self.jump(ble(0), nothing);
        self.go(&[lbz(9, OBJECT, 0), cmplwi(0, 9, kind::EVENT as u16)]);
        self.jump(beq(0, 0), done);
        self.go(&[li(8, 0), cmplwi(0, 9, kind::AUTO_EVENT as u16)]);
        self.jump(beq(0, 0), change);
        self.go(&[addi(8, 12, -1), cmplwi(0, 9, kind::SEMAPHORE as u16)]);
        self.jump(bne(0, 0), slow);
        self.put(change);
        self.go(&[stwcx_(8, OBJECT, 0)]);
        self.jump(bne(0, 0), again);
        self.put(done);
        self.go(&[isync()]);
        self.result(status::SUCCESS);
        self.put(nothing);
        // This thread may have the mutant already.
        self.go(&[lbz(9, OBJECT, 0), cmplwi(0, 9, kind::MUTANT as u16)]);
        self.jump(beq(0, 0), slow);
        self.go(&[cmplwi(0, time, 0)]);
        self.jump(beq(0, 0), slow);
        self.go(&[ld(9, time, 0), cmpldi(0, 9, 0)]);
        self.jump(bne(0, 0), slow);
        self.go(&[lwz(9, BLOCK, OTHERS), cmplwi(0, 9, 0)]);
        self.jump(bne(0, 0), slow);
        self.result(status::TIMEOUT);
    }

    /// Have r11 point to what the host tells.
    fn look(&mut self) {
        self.set(11, self.posted);
    }

    /// The same, and return unless the first argument is the controller.
    fn controller(&mut self) {
        let there = self.label();
        self.look();
        self.go(&[lwz(12, 11, posted::PAD as i16), cmplw(0, 12, A)]);
        self.jump(beq(0, 0), there);
        self.result(status::DEVICE_NOT_CONNECTED);
        self.put(there);
    }

    fn go(&mut self, words: &[u32]) {
        self.words.extend(words);
    }

    /// A place to be named later with [`Self::put`].
    fn label(&mut self) -> Label {
        self.places.push(usize::MAX);
        Label(self.places.len() - 1)
    }

    fn put(&mut self, l: Label) {
        self.places[l.0] = self.words.len();
    }

    fn here(&mut self) -> Label {
        let l = self.label();
        self.put(l);
        l
    }

    /// Any branch without its offset.
    fn jump(&mut self, branch: u32, to: Label) {
        self.jumps.push((self.words.len(), to));
        self.words.push(branch);
    }

    /// Go on in the kernel, with the arguments as they are.
    fn leave(&mut self, ordinal: u32) {
        let from = self.at + 4 * self.words.len() as u32;
        self.go(&[b((self.stubs + 8 * ordinal).wrapping_sub(from) as i32)]);
    }

    fn end(mut self) -> Vec<u32> {
        for (from, to) in self.jumps {
            let mask = if self.words[from] >> 26 == 18 { 0x03FF_FFFC } else { 0xFFFC };
            self.words[from] |= ((self.places[to.0] as i32 - from as i32) * 4) as u32 & mask;
        }
        self.words
    }

    /// Keep other threads off this processor. The level it had goes to r0.
    fn raise(&mut self) {
        self.go(&[lbz(0, BLOCK, LEVEL), li(12, DISPATCH as i16), stb(12, BLOCK, LEVEL)]);
    }

    /// Set the level to what is in a register, and return.
    fn lower(&mut self, to: u32) {
        let done = self.label();
        self.go(&[stb(to, BLOCK, LEVEL), cmplwi(0, to, DISPATCH as u16)]);
        self.jump(bge(0), done);
        // The kernel may have put this off because of the level.
        self.go(&[lwz(12, BLOCK, pcr::PENDING as i16), cmplwi(0, 12, 0)]);
        self.jump(beq(0, 0), done);
        self.go(&[mr(A, to)]);
        self.leave(LOWER);
        self.put(done);
        self.go(&[blr()]);
    }

    /// Take the lock at the first argument.
    fn acquire(&mut self) {
        let (take, taken) = (self.label(), self.label());
        self.put(take);
        self.go(&[lwarx(12, 0, A), cmplwi(0, 12, 0)]);
        self.jump(bne(0, 0), taken);
        self.go(&[stwcx_(BLOCK, 0, A)]);
        self.jump(bne(0, 0), take);
        let done = self.label();
        self.go(&[isync()]);
        self.jump(b(0), done);
        self.put(taken);
        self.go(&[PAUSE, lwz(12, A, 0), cmplwi(0, 12, 0)]);
        self.jump(bne(0, 0), taken);
        self.jump(b(0), take);
        self.put(done);
    }

    fn release(&mut self) {
        self.go(&[li(12, 0), LWSYNC, stw(12, A, 0)]);
    }

    /// Enter a critical section that is free. Leaves its count in r10 and the
    /// thread in r11.
    fn enter(&mut self, taken: Label) {
        self.go(&[addi(10, A, COUNT), lwz(11, BLOCK, pcr::THREAD as i16)]);
        let again = self.here();
        self.go(&[lwarx(12, 0, 10), cmpwi(0, 12, FREE)]);
        self.jump(bne(0, 0), taken);
        self.go(&[li(12, 0), stwcx_(12, 0, 10)]);
        self.jump(bne(0, 0), again);
        self.go(&[isync(), li(12, 1), stw(12, A, DEPTH), stw(11, A, OWNER)]);
    }

    /// Enter one that this thread is in already. Comes after [`Self::enter`].
    fn enter_again(&mut self, others: Label) {
        self.go(&[lwz(12, A, OWNER), cmplw(0, 12, 11)]);
        self.jump(bne(0, 0), others);
        self.count(1);
        self.go(&[lwz(12, A, DEPTH), addi(12, 12, 1), stw(12, A, DEPTH)]);
    }

    /// Change the count of a section, whose address is in r10.
    fn count(&mut self, by: i16) {
        let again = self.here();
        self.go(&[lwarx(12, 0, 10), addi(12, 12, by), stwcx_(12, 0, 10)]);
        self.jump(bne(0, 0), again);
    }

    fn region(&mut self, by: i16) {
        const CRITICAL: i16 = kthread::CRITICAL as i16;
        self.go(&[lwz(11, BLOCK, pcr::THREAD as i16), lwz(12, 11, CRITICAL), addi(12, 12, by), stw(12, 11, CRITICAL), blr()]);
    }

    /// Have r11 point behind the thread's slot that the first argument names.
    fn slot(&mut self, none: Label) {
        self.go(&[cmplwi(0, A, TLS_SLOTS as u16)]);
        self.jump(bge(0), none);
        self.go(&[lwz(11, BLOCK, pcr::TLS as i16), cmplwi(0, 11, 0)]);
        self.jump(beq(0, 0), none);
        self.go(&[slwi(12, A, 2), subf(11, 12, 11)]);
    }
}

/// Branch if not less, to nowhere yet.
fn bge(crf: u32) -> u32 {
    bc(4, crf * 4, 0)
}

/// Branch if not greater, to nowhere yet.
fn ble(crf: u32) -> u32 {
    bc(4, crf * 4 + 1, 0)
}

/// Put them in memory. Returns their addresses by number.
pub(crate) fn place(k: &mut Kernel, stubs: u32) -> HashMap<u32, u32> {
    /// More than any of them has.
    const SIZE: u32 = 0x180;
    let [event, semaphore] = [types::EVENT, types::SEMAPHORE].map(|n| k.variable(n));
    k.posted = k.data(posted::SIZE, 0x80);
    super::input::post(k);
    super::video::post(k);
    let posted = k.posted;
    let start = k.data(SIZE * FUNCTIONS.len() as u32, 0x80);
    let places = (start..).step_by(SIZE as usize);
    let mut all = HashMap::new();
    for (&(ordinal, write), at) in FUNCTIONS.iter().zip(places) {
        let mut code = Code { words: Vec::new(), places: Vec::new(), jumps: Vec::new(), at, stubs, posted, event, semaphore };
        write(&mut code);
        let words = code.end();
        assert!(words.len() as u32 * 4 <= SIZE);
        k.words(at, &words);
        all.insert(ordinal, at);
    }
    all
}
