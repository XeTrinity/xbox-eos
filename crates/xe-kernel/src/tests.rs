//! Small programs that call the kernel, as games do.

use std::time::{Duration, Instant};

use crate::kernel::{Kernel, status};
use crate::memory;
use crate::modules::Module;
use crate::objects::{Body, types};
use crate::threads::{Start, State, THREAD_SIZE, Tls, kind};
use crate::update::Update;
use xe_machine::{Stop, smc::Power};

/// Numbers of the functions that are called here.
mod call {
    pub const CREATE_THREAD: u32 = 0x0D;
    pub const BASE_PRIORITY: u32 = 0x81;
    pub const RESUME: u32 = 0x92;
    pub const SET_AFFINITY: u32 = 0x97;
    pub const SET_BASE_PRIORITY: u32 = 0x99;
    pub const DISABLE_BOOST: u32 = 0x9C;
    pub const SUSPEND: u32 = 0xA9;
    pub const DEREFERENCE: u32 = 0x105;
    pub const REFERENCE: u32 = 0x110;
    pub const CANCEL_TIMER: u32 = 0x54;
    pub const DELAY: u32 = 0x5A;
    pub const RETURN_TO_FIRMWARE: u32 = 0x28;
    pub const POWER_UP_CAUSE: u32 = 0x26C;
    pub const QUEUE_DPC: u32 = 0x7B;
    pub const COMPLETE_REQUEST: u32 = 0x35;
    pub const CREATE_DEVICE: u32 = 0x37;
    pub const INTERRUPT_TIME: u32 = 0x82;
    pub const RAISE_TO_DISPATCH: u32 = 0x85;
    pub const RELEASE_MUTANT: u32 = 0x87;
    pub const RELEASE_SEMAPHORE: u32 = 0x88;
    pub const SET_EVENT: u32 = 0x9D;
    pub const SET_TIMER: u32 = 0xA7;
    pub const NT_CLEAR_EVENT: u32 = 0xCE;
    pub const CREATE_EVENT: u32 = 0xD1;
    pub const CREATE_FILE: u32 = 0xD2;
    pub const CREATE_QUEUE: u32 = 0xD3;
    pub const CREATE_SEMAPHORE: u32 = 0xD5;
    pub const CREATE_TIMER: u32 = 0xD7;
    pub const NT_RELEASE_SEMAPHORE: u32 = 0xF3;
    pub const TAKE_MESSAGE: u32 = 0xF4;
    pub const NT_SET_EVENT: u32 = 0xF6;
    pub const LEAVE_MESSAGE: u32 = 0xF8;
    pub const NT_SET_TIMER: u32 = 0xFA;
    pub const NT_WAIT: u32 = 0xFD;
    pub const WAIT: u32 = 0xB0;
    pub const ACQUIRE: u32 = 0xB1;
    pub const LOWER: u32 = 0xB3;
    pub const RELEASE: u32 = 0xB4;
    pub const CLOSE: u32 = 0xCF;
    pub const CONTROL: u32 = 0xD9;
    pub const OPEN_FILE: u32 = 0xDF;
    pub const VOLUME: u32 = 0xEF;
    pub const READ_FILE: u32 = 0xF0;
    pub const WRITE_FILE: u32 = 0xFF;
    pub const YIELD: u32 = 0x101;
    pub const ENTER: u32 = 0x125;
    pub const LEAVE: u32 = 0x130;
    pub const UNLOAD_TITLE: u32 = 0x1A3;
    pub const READ_PAD: u32 = 0x1E6;
    pub const RAW_PAD: u32 = 0x1E9;
    pub const READ_KEYBOARD: u32 = 0x277;
    pub const STAY_ON: u32 = 0x27F;
    pub const ALLOCATE_POOL: u32 = 0x0B;
    pub const ALLOCATE_PHYSICAL: u32 = 0xBA;
    pub const KEEP_PHYSICAL: u32 = 0xC3;
    pub const POOL_TYPE: u32 = 0x30A;
    pub const MULTICAST: u32 = 0x205;
    pub const ON_BINDING: u32 = 0x20D;
    pub const ON_DRIVES: u32 = 0x20E;
    pub const NEXT_DRIVE: u32 = 0x210;
    pub const GAME_REGION: u32 = 0x0C;
    pub const CONSOLE_ID: u32 = 0x246;
    pub const OBSCURE_KEY: u32 = 0x24E;
    pub const AES_USING_KEY: u32 = 0x251;
    pub const OBFUSCATE: u32 = 0x254;
    pub const ALLOCATE_ENCRYPTED: u32 = 0x28A;
    pub const FREE_ENCRYPTED: u32 = 0x28B;
    pub const GET_SETTING: u32 = 0x10;
    pub const CHANGE_SETTING: u32 = 0x2BC;
    pub const END_POWER_LOSS: u32 = 0x2BA;
    pub const DISC_DRIVE_RESETS: u32 = 0x2C7;
    pub const RESET_FEWEST_PAGES: u32 = 0x38D;
    pub const SYSTEM_TIME: u32 = 0x84;
    pub const MAP_SEGMENTS: u32 = 0xC0;
    pub const UNMAP_SEGMENTS: u32 = 0xC9;
    pub const CREATE_COMPLETION: u32 = 0xD3;
    pub const CREATE_MUTANT: u32 = 0xD4;
    pub const QUERY_EVENT: u32 = 0xE6;
    pub const QUERY_COMPLETION: u32 = 0xE9;
    pub const QUERY_MUTANT: u32 = 0xEA;
    pub const QUERY_SEMAPHORE: u32 = 0xEB;
    pub const QUERY_TIMER: u32 = 0xED;
    pub const SET_COMPLETION: u32 = 0xF8;
    pub const SET_TIME: u32 = 0xF9;
    pub const WIDE_SIZE: u32 = 0x134;
    pub const TO_UTF8: u32 = 0x145;
    pub const UTF8_SIZE: u32 = 0x146;
    pub const UPPER_CHAR: u32 = 0x14A;
    pub const AES_KEY: u32 = 0x159;
    pub const SET_SETTING: u32 = 0x18;
    pub const DISPLAY_INFORMATION: u32 = 0x1BA;
    pub const VIDEO_FLAGS: u32 = 0x1C9;
    pub const QUERY_MODE: u32 = 0x1CA;
    pub const SET_MODE: u32 = 0x1D3;
    pub const ASK_FOR_MODE: u32 = 0x1D4;
    pub const QUERY_REAL_MODE: u32 = 0x2D2;
    pub const ENUMERATE_MODES: u32 = 0x270;
    pub const CRC32: u32 = 0x27B;
    pub const SHA512: u32 = 0x325;
    pub const AES_CTR: u32 = 0x35F;
    pub const AES_CBC_MAC: u32 = 0x360;
}

/// An argument of a call: a number, or what is at an address by then.
enum Arg {
    Is(u32),
    At(u32),
}
use Arg::{At, Is};

/// Instructions. They keep where to return to in r31.
struct Program {
    code: Vec<u32>,
}

impl Program {
    fn new() -> Self {
        // mflr r31
        Program { code: vec![0x7FE8_02A6] }
    }

    fn set(&mut self, r: u32, v: u32) {
        // lis r, v@h; ori r, r, v@l
        self.code.extend([0x3C00_0000 | r << 21 | v >> 16, 0x6000_0000 | r << 21 | r << 16 | v & 0xFFFF]);
    }

    fn load(&mut self, r: u32, at: u32, base: u32) {
        self.code.push(0x8000_0000 | r << 21 | base << 16 | at);
    }

    fn store(&mut self, r: u32, at: u32, base: u32) {
        self.code.push(0x9000_0000 | r << 21 | base << 16 | at);
    }

    fn call(&mut self, k: &Kernel, ordinal: u32, args: &[Arg]) {
        for (r, a) in (3..).zip(args) {
            match *a {
                Is(v) => self.set(r, v),
                At(at) => {
                    self.set(r, at);
                    self.load(r, 0, r);
                }
            }
        }
        self.go(k, ordinal);
    }

    /// Call with what is in the registers.
    fn go(&mut self, k: &Kernel, ordinal: u32) {
        self.set(12, k.export(ordinal, true));
        // mtctr r12; bctrl
        self.code.extend([0x7D89_03A6, 0x4E80_0421]);
    }

    /// Keep what a call returned.
    fn keep(&mut self, at: u32) {
        self.set(11, at);
        self.store(3, 0, 11);
    }

    fn put(&mut self, at: u32, v: u32) {
        self.set(11, at);
        self.set(12, v);
        self.store(12, 0, 11);
    }

    /// Do something again and again until a word is not 0.
    fn until(&mut self, at: u32, what: impl FnOnce(&mut Program)) {
        let start = self.code.len();
        what(self);
        self.set(11, at);
        self.load(12, 0, 11);
        // cmpwi r12, 0; beq start
        self.code.push(0x2C0C_0000);
        let back = (start as i32 - self.code.len() as i32) * 4;
        self.code.push(0x4182_0000 | back as u32 & 0xFFFC);
    }

    fn end(mut self) -> Vec<u32> {
        // mtlr r31; blr
        self.code.extend([0x7FE8_03A6, 0x4E80_0020]);
        self.code
    }
}

struct Console {
    k: Kernel,
    free: u32,
}

impl Console {
    fn new() -> Self {
        let mut k = Kernel::new(Update::default(), 0).unwrap();
        let free = k.memory.allocate(memory::TITLE_LARGE, memory::LARGE).unwrap();
        k.tidy();
        Console { k, free }
    }

    /// Memory of a program, all 0.
    fn room(&mut self, size: u32) -> u32 {
        let at = self.free;
        self.free += size.next_multiple_of(0x20);
        at
    }

    fn code(&mut self, words: &[u32]) -> u32 {
        let at = self.room(4 * words.len() as u32);
        self.k.words(at, words);
        at
    }

    fn text(&mut self, s: &str) -> u32 {
        let at = self.room(8 + s.len() as u32);
        let size = s.len() as u32;
        self.k.words(at, &[size << 16 | size, at + 8]);
        self.k.write(at + 8, s.as_bytes());
        at
    }

    fn start(&mut self, cpu: usize, priority: i32, p: Program) {
        let pc = self.code(&p.end());
        let kind = self.k.variable(types::THREAD);
        let at = self.k.create_object(kind, THREAD_SIZE, Body::Plain).unwrap();
        let start = Start { system: false, suspended: false, stack: 0x4000, pc, args: [0; 2], cpu, tls: Tls::default() };
        assert!(self.k.start_thread(at, start));
        self.k.set_priority(at, priority);
    }

    /// Run until every program has ended.
    fn run(&mut self) {
        // Only for programs that hang. Neither runs nor the console's time tell
        // that: side by side, a run can be over after a few instructions, and
        // time goes faster while all of them spin.
        let end = Instant::now() + Duration::from_secs(60);
        while Instant::now() < end {
            let stop = self.k.run(1_000_000, &[]);
            assert!(matches!(stop, Stop::Limit), "{stop:?}");
            let idle = self.k.threads.values().filter(|t| t.priority < 0).count();
            if self.k.threads.len() == idle {
                return;
            }
        }
        panic!("the programs do not end:\n{}", self.k.list_threads());
    }
}

/// Instructions that do something to the lock at an address.
type Step = dyn Fn(&mut Program, &Kernel, u32);

/// Have two threads on each processor add to a counter many times, each time
/// with `take` before and `leave` after it, first with the processors taking
/// turns and then side by side. No addition may get lost.
fn count_together(take: &Step, leave: &Step, prepare: &dyn Fn(&mut Console, u32)) {
    const EACH: u32 = 3000;
    const THREADS: usize = 12;
    for parallel in [false, true] {
        let mut c = Console::new();
        (c.k.machine.parallel, c.k.machine.real_time) = (parallel, parallel);
        let (lock, count) = (c.room(0x20), c.room(4));
        prepare(&mut c, lock);
        for i in 0..THREADS {
            let mut p = Program::new();
            p.set(30, EACH);
            let start = p.code.len();
            take(&mut p, &c.k, lock);
            p.set(29, count);
            p.load(28, 0, 29);
            // addi r28, r28, 1
            p.code.push(0x3B9C_0001);
            p.store(28, 0, 29);
            leave(&mut p, &c.k, lock);
            // addic. r30, r30, -1; bne start
            p.code.push(0x37DE_FFFF);
            let back = (start as i32 - p.code.len() as i32) * 4;
            p.code.push(0x4082_0000 | back as u32 & 0xFFFC);
            c.start(i % 6, 13, p);
        }
        c.run();
        assert_eq!(c.k.r32(count), THREADS as u32 * EACH, "parallel: {parallel}");
    }
}

#[test]
fn a_critical_section_keeps_others_out() {
    let enter = |p: &mut Program, k: &Kernel, at| p.call(k, call::ENTER, &[Is(at)]);
    let leave = |p: &mut Program, k: &Kernel, at| p.call(k, call::LEAVE, &[Is(at)]);
    for spins in [0, 1000] {
        count_together(&enter, &leave, &|c, at| crate::calls::new_section(&mut c.k, at, spins));
    }
    // A thread can enter again what it is in.
    let twice = move |p: &mut Program, k: &Kernel, at| (0..2).for_each(|_| enter(p, k, at));
    let back = move |p: &mut Program, k: &Kernel, at| (0..2).for_each(|_| leave(p, k, at));
    count_together(&twice, &back, &|c, at| crate::calls::new_section(&mut c.k, at, 0));
}

#[test]
fn a_spin_lock_keeps_others_out() {
    let take = |p: &mut Program, k: &Kernel, at| {
        p.call(k, call::ACQUIRE, &[Is(at)]);
        // mr r27, r3
        p.code.push(0x7C7B_1B78);
    };
    let leave = |p: &mut Program, k: &Kernel, at| {
        p.set(3, at);
        // mr r4, r27
        p.code.push(0x7F64_DB78);
        p.go(k, call::RELEASE);
    };
    count_together(&take, &leave, &|_, _| ());
}

/// An event that one thread at a time gets past serves as a lock, and so does a
/// semaphore. A thread whose wait nobody ends would keep the programs from
/// ending.
#[test]
fn no_wait_is_forgotten() {
    const AUTO: Arg = Is(1);
    let wait = |p: &mut Program, k: &Kernel, at| p.call(k, call::WAIT, &[Is(at), Is(3), Is(1), Is(0), Is(0)]);
    let set = |p: &mut Program, k: &Kernel, at| p.call(k, call::SET_EVENT, &[Is(at), Is(0), Is(0)]);
    let release = |p: &mut Program, k: &Kernel, at| p.call(k, call::RELEASE_SEMAPHORE, &[Is(at), Is(0), Is(1), Is(0)]);
    count_together(&wait, &set, &|c, at| c.k.dispatcher(at, kind::AUTO_EVENT, 1));
    count_together(&wait, &release, &|c, at| {
        c.k.dispatcher(at, kind::SEMAPHORE, 1);
        c.k.w32(at + 0x10, 1);
    });

    // The same by their handles.
    let wait = |p: &mut Program, k: &Kernel, at| p.call(k, call::NT_WAIT, &[At(at), Is(1), Is(0), Is(0)]);
    let set = |p: &mut Program, k: &Kernel, at| p.call(k, call::NT_SET_EVENT, &[At(at), Is(0)]);
    let release = |p: &mut Program, k: &Kernel, at| p.call(k, call::NT_RELEASE_SEMAPHORE, &[At(at), Is(1), Is(0)]);
    let make = |c: &mut Console, ordinal: u32, args: &[Arg]| {
        let mut p = Program::new();
        p.call(&c.k, ordinal, args);
        c.start(0, 13, p);
        c.run();
    };
    count_together(&wait, &set, &|c, at| make(c, call::CREATE_EVENT, &[Is(at), Is(0), AUTO, Is(1)]));
    count_together(&wait, &release, &|c, at| make(c, call::CREATE_SEMAPHORE, &[Is(at), Is(0), Is(1), Is(1)]));
}

#[test]
fn events_and_semaphores_tell_their_state() {
    const MOST: u32 = 5;
    let mut c = Console::new();
    let [event, auto, semaphore, now, before] = std::array::from_fn(|_| c.room(8));
    let results: Vec<u32> = (0..12).map(|_| c.room(4)).collect();
    let mut p = Program::new();
    p.call(&c.k, call::CREATE_EVENT, &[Is(event), Is(0), Is(0), Is(0)]);
    p.call(&c.k, call::CREATE_EVENT, &[Is(auto), Is(0), Is(1), Is(1)]);
    p.call(&c.k, call::CREATE_SEMAPHORE, &[Is(semaphore), Is(0), Is(1), Is(MOST)]);
    let mut n = results.iter();
    let mut poll = |p: &mut Program, k: &Kernel, handle| {
        p.call(k, call::NT_WAIT, &[At(handle), Is(1), Is(0), Is(now)]);
        p.keep(*n.next().unwrap());
    };
    // It stays set until somebody clears it.
    poll(&mut p, &c.k, event);
    p.call(&c.k, call::NT_SET_EVENT, &[At(event), Is(before)]);
    poll(&mut p, &c.k, event);
    poll(&mut p, &c.k, event);
    p.call(&c.k, call::NT_SET_EVENT, &[At(event), Is(before + 4)]);
    p.call(&c.k, call::NT_CLEAR_EVENT, &[At(event)]);
    poll(&mut p, &c.k, event);
    // The first wait takes this one.
    poll(&mut p, &c.k, auto);
    poll(&mut p, &c.k, auto);
    // One was there, and two more come.
    p.call(&c.k, call::NT_RELEASE_SEMAPHORE, &[At(semaphore), Is(2), Is(0)]);
    (0..4).for_each(|_| poll(&mut p, &c.k, semaphore));
    p.call(&c.k, call::NT_RELEASE_SEMAPHORE, &[At(semaphore), Is(MOST + 1), Is(0)]);
    p.keep(results[10]);
    // An event is no semaphore.
    p.call(&c.k, call::NT_RELEASE_SEMAPHORE, &[At(event), Is(1), Is(0)]);
    p.keep(results[11]);
    c.start(4, 13, p);
    c.run();
    const YES: u32 = status::SUCCESS;
    const NO: u32 = status::TIMEOUT;
    let seen: Vec<u32> = results.iter().map(|&at| c.k.r32(at)).collect();
    let wrong = [status::SEMAPHORE_LIMIT_EXCEEDED, status::OBJECT_TYPE_MISMATCH];
    assert_eq!(seen, [&[NO, YES, YES, NO, YES, NO, YES, YES, YES, NO][..], &wrong].concat());
    assert_eq!([c.k.r32(before), c.k.r32(before + 4)], [0, 1]);
}

#[test]
fn a_thread_gets_the_mutant_again_that_it_has() {
    let mut c = Console::new();
    let (mutant, now, results) = (c.room(0x20), c.room(8), [c.room(4), c.room(4)]);
    let (taken, tried) = (c.room(4), c.room(4));
    c.k.put_mutant(mutant, false);
    let poll = |p: &mut Program, k: &Kernel| p.call(k, call::WAIT, &[Is(mutant), Is(3), Is(1), Is(0), Is(now)]);
    let mut owner = Program::new();
    (0..2).for_each(|_| poll(&mut owner, &c.k));
    owner.keep(results[0]);
    owner.put(taken, 1);
    owner.until(tried, |_| ());
    c.start(0, 13, owner);
    let mut other = Program::new();
    other.until(taken, |_| ());
    poll(&mut other, &c.k);
    other.keep(results[1]);
    other.put(tried, 1);
    c.start(1, 13, other);
    c.run();
    assert_eq!(results.map(|at| c.k.r32(at)), [status::SUCCESS, status::TIMEOUT]);
}

#[test]
fn a_wait_goes_on_after_a_deferred_call() {
    for parallel in [false, true] {
        let mut c = Console::new();
        (c.k.machine.parallel, c.k.machine.real_time) = (parallel, parallel);
        let (event, short, call) = (c.room(0x10), c.room(8), c.room(0x20));
        let [begun, queued, called, result, state] = std::array::from_fn(|_| c.room(4));
        c.k.dispatcher(event, kind::EVENT, 0);
        c.k.w64(short, -50_000i64 as u64);
        let mut mark = Program::new();
        mark.put(called, 1);
        let mark = c.code(&mark.end());
        // For the second processor.
        c.k.words(call, &[0x1300_0200, 0, 0, mark]);
        let mut waits = Program::new();
        // Interrupts off, so that the call comes when the thread waits:
        // li r5, 0; mtmsrd r5, 1
        waits.code.extend([0x38A0_0000, 0x7CA1_0164]);
        waits.put(begun, 1);
        waits.until(queued, |_| ());
        waits.call(&c.k, call::WAIT, &[Is(event), Is(3), Is(1), Is(0), Is(0)]);
        waits.keep(result);
        waits.set(11, event);
        waits.load(3, 4, 11);
        waits.keep(state);
        c.start(1, 13, waits);
        let mut sets = Program::new();
        sets.until(begun, |_| ());
        sets.call(&c.k, call::QUEUE_DPC, &[Is(call), Is(0), Is(0)]);
        sets.put(queued, 1);
        sets.call(&c.k, call::DELAY, &[Is(1), Is(0), Is(short)]);
        sets.call(&c.k, call::SET_EVENT, &[Is(event), Is(0), Is(0)]);
        c.start(0, 13, sets);
        c.run();
        let seen = [called, result, state].map(|at| c.k.r32(at));
        assert_eq!(seen, [1, status::SUCCESS, 1], "parallel: {parallel}");
    }
}

#[test]
fn a_handle_can_be_closed_while_others_use_it() {
    const TIMES: u32 = 1000;
    let mut c = Console::new();
    (c.k.machine.parallel, c.k.machine.real_time) = (true, true);
    let (handle, now, done) = (c.room(4), c.room(8), c.room(4));
    let nothing = c.code(&[0x4E80_0020]);
    let mut p = Program::new();
    p.set(30, TIMES);
    let start = p.code.len();
    p.call(&c.k, call::CREATE_THREAD, &[Is(handle), Is(0x4000), Is(0), Is(0), Is(nothing), Is(0), Is(0x0400_0000)]);
    p.call(&c.k, call::DELAY, &[Is(1), Is(0), Is(now)]);
    p.call(&c.k, call::CLOSE, &[At(handle)]);
    // addic. r30, r30, -1; bne start
    p.code.push(0x37DE_FFFF);
    let back = (start as i32 - p.code.len() as i32) * 4;
    p.code.push(0x4082_0000 | back as u32 & 0xFFFC);
    p.put(done, 1);
    c.start(0, 13, p);
    for cpu in [1, 3, 4, 5] {
        let mut p = Program::new();
        p.until(done, |p| p.call(&c.k, call::NT_WAIT, &[At(handle), Is(1), Is(0), Is(now)]));
        c.start(cpu, 13, p);
    }
    c.run();
}

/// Groove Music's threads read their own handle, which whoever makes them puts
/// there afterwards.
#[test]
fn who_makes_a_thread_gets_to_keep_its_handle_before_it_reads_it() {
    const TIMES: u32 = 100;
    for parallel in [false, true] {
        let mut c = Console::new();
        (c.k.machine.parallel, c.k.machine.real_time) = (parallel, parallel);
        let (handle, kept, seen) = (c.room(4), c.room(4 * TIMES), c.room(4 * TIMES));
        let mut reads = Program::new();
        reads.load(4, 0, 3);
        reads.store(4, seen - kept, 3);
        let reads = c.code(&reads.end());
        let mut p = Program::new();
        for i in 0..TIMES {
            p.set(30, 1 + 20 * i);
            // addic. r30, r30, -1; bne back to it
            p.code.extend([0x37DE_FFFF, 0x4082_FFFC]);
            let at = kept + 4 * i;
            p.call(&c.k, call::CREATE_THREAD, &[Is(handle), Is(0x4000), Is(0), Is(0), Is(reads), Is(at), Is(0x0400_0000)]);
            p.set(5, handle);
            p.load(5, 0, 5);
            p.set(6, at);
            p.store(5, 0, 6);
        }
        c.start(0, 13, p);
        c.run();
        let missed = (0..TIMES).filter(|i| c.k.r32(seen + 4 * i) == 0).count();
        assert_eq!(missed, 0, "parallel: {parallel}");
    }
}

/// What the console's own kernel answers.
#[test]
fn the_priority_of_a_thread_that_ended_is_known() {
    let mut c = Console::new();
    let [handle, object, asked, old, changed, suspended, twice, first, second, mask] = std::array::from_fn(|_| c.room(4));
    let long = c.room(8);
    c.k.w64(long, -100_000i64 as u64);
    let nothing = c.code(&[0x4E80_0020]);
    let mut p = Program::new();
    // On the third processor, and suspended.
    p.call(&c.k, call::CREATE_THREAD, &[Is(handle), Is(0x4000), Is(0), Is(0), Is(nothing), Is(0), Is(0x0400_0001)]);
    p.call(&c.k, call::REFERENCE, &[At(handle), Is(0), Is(object)]);
    p.call(&c.k, call::SET_BASE_PRIORITY, &[At(object), Is(3)]);
    p.call(&c.k, call::RESUME, &[At(object)]);
    p.call(&c.k, call::NT_WAIT, &[At(handle), Is(1), Is(0), Is(0)]);
    p.call(&c.k, call::DELAY, &[Is(1), Is(0), Is(long)]);
    for (at, ordinal, argument) in [
        (asked, call::BASE_PRIORITY, 0),
        (old, call::SET_BASE_PRIORITY, 1),
        (changed, call::BASE_PRIORITY, 0),
        (suspended, call::SUSPEND, 0),
        (twice, call::SUSPEND, 0),
        (first, call::DISABLE_BOOST, 1),
        (second, call::DISABLE_BOOST, 1),
    ] {
        p.call(&c.k, ordinal, &[At(object), Is(argument)]);
        p.keep(at);
    }
    p.call(&c.k, call::SET_AFFINITY, &[At(object), Is(2), Is(mask)]);
    p.call(&c.k, call::CLOSE, &[At(handle)]);
    p.call(&c.k, call::DEREFERENCE, &[At(object)]);
    c.start(0, 13, p);
    c.run();
    assert_eq!([asked, old, changed].map(|at| c.k.r32(at)), [3, 3, 1]);
    assert_eq!([suspended, twice].map(|at| c.k.r32(at)), [0, 0]);
    assert_eq!([first, second].map(|at| c.k.r32(at)), [0, 1]);
    assert_eq!(c.k.r32(mask), 4);
    assert!(c.k.ended.is_empty());
}

#[test]
fn others_run_while_a_thread_waits_for_a_section() {
    let mut c = Console::new();
    c.k.machine.parallel = true;
    let (section, long) = (c.room(0x20), c.room(8));
    let [held, ran, before] = std::array::from_fn(|_| c.room(4));
    // The most there is.
    crate::calls::new_section(&mut c.k, section, 0xFF00);
    c.k.w64(long, -1_000_000i64 as u64);
    let mut holds = Program::new();
    holds.call(&c.k, call::ENTER, &[Is(section)]);
    holds.put(held, 1);
    holds.call(&c.k, call::DELAY, &[Is(1), Is(0), Is(long)]);
    holds.call(&c.k, call::LEAVE, &[Is(section)]);
    c.start(0, 13, holds);
    let mut high = Program::new();
    high.until(held, |_| ());
    high.call(&c.k, call::ENTER, &[Is(section)]);
    high.set(11, ran);
    high.load(3, 0, 11);
    high.keep(before);
    high.call(&c.k, call::LEAVE, &[Is(section)]);
    c.start(2, 14, high);
    let mut low = Program::new();
    low.put(ran, 1);
    c.start(2, 13, low);
    c.run();
    assert_eq!(c.k.r32(before), 1);
}

#[test]
fn another_thread_takes_over_when_the_level_goes_down() {
    let mut c = Console::new();
    let (event, woken, before) = (c.room(0x10), c.room(4), c.room(4));
    c.k.dispatcher(event, kind::EVENT, 0);
    let mut high = Program::new();
    high.call(&c.k, call::WAIT, &[Is(event), Is(3), Is(1), Is(0), Is(0)]);
    high.put(woken, 1);
    c.start(1, 17, high);
    let mut low = Program::new();
    low.call(&c.k, call::RAISE_TO_DISPATCH, &[]);
    low.call(&c.k, call::SET_EVENT, &[Is(event), Is(0), Is(0)]);
    // The other one is ready, but may not run yet.
    low.set(11, woken);
    low.load(3, 0, 11);
    low.keep(before);
    low.call(&c.k, call::LOWER, &[Is(0)]);
    low.until(woken, |_| ());
    c.start(1, 13, low);
    // Far less than a turn, after which it would run anyway.
    let stop = c.k.run(200_000, &[]);
    assert!(matches!(stop, Stop::Limit), "{stop:?}");
    assert_eq!([c.k.r32(before), c.k.r32(woken)], [0, 1]);
    c.run();
}

#[test]
fn yielding_lets_threads_go_first_that_rank_lower() {
    let mut c = Console::new();
    let done = c.room(4);
    let mut high = Program::new();
    high.until(done, |p| p.call(&c.k, call::YIELD, &[]));
    c.start(3, 17, high);
    let mut low = Program::new();
    low.put(done, 1);
    c.start(3, 13, low);
    c.run();
}

#[test]
fn others_run_at_once_where_a_thread_moved_away() {
    const THREAD: u32 = 0x100;
    let mut c = Console::new();
    let ran = c.room(4);
    let mut high = Program::new();
    high.load(3, THREAD, 13);
    high.set(4, 1 << 2);
    high.set(5, 0);
    high.go(&c.k, call::SET_AFFINITY);
    high.until(ran, |_| ());
    c.start(0, 14, high);
    let mut low = Program::new();
    low.put(ran, 1);
    c.start(0, 13, low);
    let moved = |k: &Kernel| k.threads.values().any(|t| t.priority == 14 && t.cpu == 2);
    while !moved(&c.k) {
        c.k.run(1, &[]);
    }
    c.k.run(1, &[]);
    let now = c.k.cpus[0].thread;
    assert_eq!(c.k.threads[&now].priority, 13, "nobody runs, though someone is ready");
    c.run();
}

#[test]
fn equal_threads_take_turns() {
    let mut c = Console::new();
    let marks = [c.room(4), c.room(4)];
    for i in 0..2 {
        let mut p = Program::new();
        p.put(marks[i], 1);
        p.until(marks[1 - i], |_| ());
        c.start(2, 13, p);
    }
    c.run();
}

#[test]
fn a_wait_ends_with_the_event_or_when_its_time_is_over() {
    const MS: i64 = 10_000;
    let mut c = Console::new();
    let (event, never) = (c.room(0x10), c.room(0x10));
    for at in [event, never] {
        c.k.dispatcher(at, kind::EVENT, 0);
    }
    let (long, short) = (c.room(8), c.room(8));
    c.k.w64(long, (-1000 * MS) as u64);
    c.k.w64(short, (-5 * MS) as u64);
    let results = [c.room(4), c.room(4)];
    let mut waits = Program::new();
    for (at, until, result) in [(event, long, results[0]), (never, short, results[1])] {
        waits.call(&c.k, call::WAIT, &[Is(at), Is(3), Is(1), Is(0), Is(until)]);
        waits.keep(result);
    }
    c.start(0, 13, waits);
    let mut sets = Program::new();
    sets.call(&c.k, call::DELAY, &[Is(1), Is(0), Is(short)]);
    sets.call(&c.k, call::SET_EVENT, &[Is(event), Is(0), Is(0)]);
    c.start(5, 13, sets);
    c.run();
    assert_eq!(results.map(|at| c.k.r32(at)), [status::SUCCESS, status::TIMEOUT]);
    let took = c.k.now() as i64;
    assert!((10 * MS..1000 * MS).contains(&took), "{took}");
}

#[test]
fn memory_can_be_told_to_outlast_the_title() {
    const TITLES: Arg = Is(1);
    const SYSTEMS: Arg = Is(2);
    let mut c = Console::new();
    let got = answers(
        &mut c,
        &[
            (call::ALLOCATE_PHYSICAL, &[TITLES, Is(0x1000), Is(4), Is(0), Is(u32::MAX), Is(0)]),
            (call::ALLOCATE_PHYSICAL, &[TITLES, Is(0x1000), Is(4), Is(0), Is(u32::MAX), Is(0)]),
            (call::ALLOCATE_POOL, &[Is(0x100), Is(0), TITLES]),
            (call::ALLOCATE_POOL, &[Is(0x100), Is(0), SYSTEMS]),
        ],
    );
    let [stays, goes, titles, systems] = got[..] else { panic!() };
    let got = answers(
        &mut c,
        &[
            (call::KEEP_PHYSICAL, &[Is(stays), Is(1)]),
            (call::KEEP_PHYSICAL, &[Is(stays + 0x1000_0000), Is(1)]),
            (call::POOL_TYPE, &[Is(titles)]),
            (call::POOL_TYPE, &[Is(systems)]),
        ],
    );
    assert_eq!(got, [status::SUCCESS, status::INVALID_PARAMETER, 1, 2]);
    crate::title::free_memory(&mut c.k);
    let left = [stays, goes].map(|at| c.k.memory.physical.contains_key(&crate::memory::physical_of(at)));
    assert_eq!(left, [true, false]);
}

#[test]
fn the_time_programs_ask_for_is_that_of_waits() {
    const WAIT: u64 = 100_000;
    let mut c = Console::new();
    let (wait, times) = (c.room(8), [c.room(8), c.room(8)]);
    c.k.w64(wait, WAIT.wrapping_neg());
    let mut p = Program::new();
    for at in times {
        p.call(&c.k, call::DELAY, &[Is(1), Is(0), Is(wait)]);
        p.go(&c.k, call::INTERRUPT_TIME);
        p.set(11, at);
        // std r3, 0(r11)
        p.code.push(0xF86B_0000);
    }
    c.start(2, 13, p);
    c.run();
    let [first, second] = times.map(|at| c.k.r64(at));
    let now = c.k.now();
    for passed in [first, second - first] {
        assert!((WAIT..2 * WAIT).contains(&passed), "{first} {second}");
    }
    assert!((second..10 * WAIT).contains(&now), "{second} {now}");
}

#[test]
fn a_call_through_nothing_stops_the_machine() {
    let mut c = Console::new();
    let mut p = Program::new();
    p.set(11, 0);
    p.load(12, 0, 11);
    c.start(0, 13, p);
    let Stop::Halt(why) = c.k.run(1_000_000, &[]) else { panic!("it goes on") };
    assert!(why.to_string().contains("nothing is at address 0x0"), "{why}");
    assert!(c.k.threads.values().any(|t| !matches!(t.state, State::Ended) && t.priority == 13));
}

#[test]
fn calls_that_worked_say_so() {
    let mut c = Console::new();
    let (data, sizes) = (c.room(0x100), c.room(0x10));
    let calls: [(u32, &[Arg]); 4] = [
        (call::END_POWER_LOSS, &[Is(data)]),
        (call::DISC_DRIVE_RESETS, &[Is(data)]),
        (call::RESET_FEWEST_PAGES, &[Is(sizes), Is(sizes + 4), Is(sizes + 8), Is(sizes + 0xC)]),
        (call::OBFUSCATE, &[Is(1), Is(data), Is(0x20), Is(data + 0x40), Is(sizes)]),
    ];
    let mut p = Program::new();
    let results = calls.map(|(ordinal, args)| {
        let at = c.room(4);
        c.k.w32(at, !0);
        p.call(&c.k, ordinal, args);
        p.keep(at);
        (ordinal, at)
    });
    c.start(0, 13, p);
    c.run();
    for (ordinal, at) in results {
        assert_eq!(c.k.r32(at), status::SUCCESS, "{ordinal:#x}");
    }
}

/// Make one call after the other and return what each gave back.
fn answers(c: &mut Console, calls: &[(u32, &[Arg])]) -> Vec<u32> {
    let mut p = Program::new();
    let results = c.room(4 * calls.len() as u32);
    for ((ordinal, args), at) in calls.iter().zip((results..).step_by(4)) {
        p.call(&c.k, *ordinal, args);
        p.keep(at);
    }
    c.start(0, 13, p);
    c.run();
    (0..calls.len() as u32).map(|i| c.k.r32(results + 4 * i)).collect()
}

#[test]
fn encrypted_memory_is_the_systems_or_the_titles() {
    const SYSTEM: Arg = Is(2);
    const TITLE: Arg = Is(1);
    let mut c = Console::new();
    let [system, own, title] = std::array::from_fn(|_| c.room(4));
    let got = answers(
        &mut c,
        &[
            (call::ALLOCATE_ENCRYPTED, &[SYSTEM, Is(0x22), Is(system)]),
            (call::ALLOCATE_ENCRYPTED, &[TITLE, Is(0x1_0001), Is(own)]),
            (call::ALLOCATE_ENCRYPTED, &[TITLE, Is(0), Is(title)]),
            (call::ALLOCATE_ENCRYPTED, &[TITLE, Is(0x22), Is(title)]),
        ],
    );
    assert_eq!(got, [status::SUCCESS, status::SUCCESS, status::INVALID_PARAMETER, status::SUCCESS]);
    let at = [system, own, title].map(|a| c.k.r32(a));
    assert_eq!(at, [0x8C00_0000, 0x8D00_0000, 0x8D02_0000]);
    let physical = at.map(|a| c.k.memory.translate(a).unwrap().0);
    assert!(physical[0] < 0x200_0000 && physical[1] >= 0x200_0000, "{physical:x?}");

    let calls: [(u32, &[Arg]); 6] = [
        (call::FREE_ENCRYPTED, &[SYSTEM, Is(at[0] + 0x20)]),
        (call::FREE_ENCRYPTED, &[SYSTEM, Is(at[1])]),
        (call::FREE_ENCRYPTED, &[TITLE, Is(at[1] + 0x1_0000)]),
        (call::FREE_ENCRYPTED, &[TITLE, Is(at[1])]),
        (call::FREE_ENCRYPTED, &[TITLE, Is(at[1])]),
        (call::FREE_ENCRYPTED, &[SYSTEM, Is(at[0])]),
    ];
    let wrong = status::INVALID_PARAMETER;
    assert_eq!(answers(&mut c, &calls), [status::NOT_AT_BASE, wrong, wrong, status::SUCCESS, wrong, status::SUCCESS]);

    // What a title does not give back goes when it ends.
    assert_eq!(at.map(|a| c.k.memory.translate(a).is_some()), [false, false, true]);
    crate::title::free_memory(&mut c.k);
    assert!(c.k.memory.translate(at[2]).is_none());
}

/// Avatars without an owner have the number 0. A console with that number would
/// look for the owner of a random one, and some games stop without it.
#[test]
fn the_console_has_a_number() {
    let mut c = Console::new();
    let (number, text) = (c.room(8), c.room(0x10));
    c.k.w32(text + 12, !0);
    assert_eq!(answers(&mut c, &[(call::CONSOLE_ID, &[Is(number), Is(text)])]), [status::SUCCESS]);
    let id = c.k.bytes(number, 5).iter().fold(0, |n, &b| n << 8 | b as u64);
    let digits: u64 = format!("{}", id >> 4).bytes().map(|d| (d - b'0') as u64).sum();
    assert!(id != 0 && digits % 10 == id & 15, "{id:x}");
    assert_eq!(c.k.bytes(text, 12), format!("{:011}{}", id >> 4, id & 15).as_bytes());
    assert_eq!(c.k.r32(text + 12), !0, "no more than the 12 digits");
}

#[test]
fn older_updates_ask_for_the_fewest_pages_of_only_two() {
    const UNUSED: Arg = Is(0x17);
    let mut c = Console::new();
    c.k.update.version = 17349 << 8;
    let sizes = c.room(0x10);
    assert_eq!(answers(&mut c, &[(call::RESET_FEWEST_PAGES, &[Is(sizes), Is(sizes + 4), UNUSED, UNUSED])]), [status::SUCCESS]);
    assert!(c.k.r32(sizes) != 0 && c.k.r32(sizes + 4) != 0);
}

#[test]
fn the_date_can_be_set() {
    const DATE: u64 = 0x01D0_0000_0000_0000;
    let mut c = Console::new();
    let (new, old, now) = (c.room(8), c.room(8), c.room(8));
    c.k.w64(new, DATE);
    let before = c.k.date();
    let got = answers(&mut c, &[(call::SET_TIME, &[Is(new), Is(old)]), (call::SYSTEM_TIME, &[Is(now)])]);
    assert_eq!(got[0], status::SUCCESS);
    assert!((before..before + 10_000_000).contains(&c.k.r64(old)));
    assert!((DATE..DATE + 10_000_000).contains(&c.k.r64(now)));
}

#[test]
fn text_is_measured_and_written_as_utf8() {
    let mut c = Console::new();
    let (text, out, size) = (c.room(0x20), c.room(0x20), c.room(4));
    // a, é, €, and half of a pair.
    for (i, u) in [0x61u16, 0xE9, 0x20AC, 0xD83D].into_iter().enumerate() {
        c.k.w16(text + 2 * i as u32, u);
    }
    let calls: [(u32, &[Arg]); 5] = [
        (call::UTF8_SIZE, &[Is(text), Is(6), Is(1)]),
        // Half a character counts as one.
        (call::UTF8_SIZE, &[Is(text), Is(3), Is(1)]),
        // € has no room any more.
        (call::TO_UTF8, &[Is(text), Is(6), Is(1), Is(out), Is(5)]),
        (call::WIDE_SIZE, &[Is(size), Is(text), Is(4)]),
        (call::UPPER_CHAR, &[Is(0xE9)]),
    ];
    let got = answers(&mut c, &calls);
    assert_eq!([got[0], got[1], got[2], got[4]], [6, 3, 3, 0xC9]);
    assert_eq!(c.k.bytes(out, 6), *"aé\0\0\0".as_bytes());
    assert_eq!(c.k.r32(size), 8);
}

/// Examples from the standards: RFC 1952's checksum, FIPS 180-4 and SP 800-38A.
#[test]
fn hashes_and_ciphers_give_what_the_standards_say() {
    const DATA: u128 = 0x6BC1BEE2_2E409F96_E93D7E11_7393172A;
    let mut c = Console::new();
    let (digits, abc, sum) = (c.room(9), c.room(3), c.room(0x40));
    c.k.write(digits, b"123456789");
    c.k.write(abc, b"abc");
    let (key, schedule, data, counter, out) = (c.room(0x10), c.room(0x160), c.room(0x10), c.room(0x10), c.room(0x20));
    c.k.write(key, &0x2B7E1516_28AED2A6_ABF71588_09CF4F3Cu128.to_be_bytes());
    c.k.write(data, &DATA.to_be_bytes());
    c.k.write(counter, &0xF0F1F2F3_F4F5F6F7_F8F9FAFB_FCFDFEFFu128.to_be_bytes());
    let calls: [(u32, &[Arg]); 5] = [
        (call::CRC32, &[Is(0), Is(digits), Is(9)]),
        (call::SHA512, &[Is(abc), Is(3), Is(0), Is(0), Is(0), Is(0), Is(sum), Is(0x40)]),
        (call::AES_KEY, &[Is(schedule), Is(key)]),
        (call::AES_CTR, &[Is(schedule), Is(data), Is(0x10), Is(out), Is(counter)]),
        // Of one block it is that block in the simplest mode.
        (call::AES_CBC_MAC, &[Is(schedule), Is(data), Is(0x10), Is(out + 0x10)]),
    ];
    assert_eq!(answers(&mut c, &calls)[0], 0xCBF4_3926);
    assert_eq!(c.k.r64(sum), 0xDDAF_35A1_9361_7ABA);
    assert_eq!(c.k.r64(sum + 0x38), 0x2A9A_C94F_A54C_A49F);
    let block = |k: &mut Kernel, at| u128::from_be_bytes(k.bytes(at, 0x10).try_into().unwrap());
    assert_eq!(block(&mut c.k, out), 0x874D6191_B620E326_1BEF6864_990DB6CE);
    assert_eq!(block(&mut c.k, counter), 0xF0F1F2F3_F4F5F6F7_F8F9FAFB_FCFDFF00);
    assert_eq!(block(&mut c.k, out + 0x10), 0x3AD77BB4_0D7A3660_A89ECAF3_2466EF97);
}

#[test]
fn pages_that_lie_apart_can_be_used_in_one_piece() {
    const PAGE: u32 = memory::PAGE;
    let mut c = Console::new();
    let (list, lent) = (c.room(8), c.room(4));
    let far = c.k.memory.allocate(memory::TITLE_LARGE, memory::LARGE).unwrap();
    c.k.tidy();
    c.k.words(list, &[far + 2 * PAGE, far]);
    c.k.w32(far + 2 * PAGE + 8, 1);
    c.k.w32(far + 8, 2);
    let mut p = Program::new();
    p.call(&c.k, call::MAP_SEGMENTS, &[Is(0), Is(list), Is(2 * PAGE), Is(0)]);
    p.keep(lent);
    c.start(0, 13, p);
    c.run();
    let at = c.k.r32(lent);
    assert_eq!([c.k.r32(at + 8), c.k.r32(at + PAGE + 8)], [1, 2]);
    c.k.w32(at + PAGE + 8, 3);
    assert_eq!(c.k.r32(far + 8), 3);
    answers(&mut c, &[(call::UNMAP_SEGMENTS, &[Is(at)])]);
    assert!(c.k.memory.translate(at).is_none());
    assert_eq!([c.k.r32(far + 2 * PAGE + 8), c.k.r32(far + 8)], [1, 3]);
}

#[test]
fn a_program_can_turn_the_console_off_or_start_it_anew() {
    for (way, what) in [(1, Power::Restart(0x30)), (6, Power::Restart(0x33)), (7, Power::Off)] {
        let mut c = Console::new();
        let after = c.room(4);
        let mut p = Program::new();
        p.call(&c.k, call::RETURN_TO_FIRMWARE, &[Is(way)]);
        p.put(after, 1);
        c.start(0, 13, p);
        let stop = c.k.run(1_000_000_000, &[]);
        assert!(matches!(stop, Stop::Power(w) if w == what), "{way}: {stop:?}");
        assert_eq!(c.k.r32(after), 0, "nothing comes after it");
    }
}

#[test]
fn a_title_that_says_it_is_done_stays_until_its_threads_have_ended() {
    let mut c = Console::new();
    c.k.modules.push(Module { name: "title.xex".into(), ..Module::default() });
    assert_eq!(answers(&mut c, &[(call::UNLOAD_TITLE, &[])]), [status::SUCCESS]);
    assert!(c.k.module_named("title.xex").is_some());
}

#[test]
fn a_part_of_a_setting_can_be_changed() {
    let mut c = Console::new();
    let out = c.room(4);
    let calls: [(u32, &[Arg]); 3] = [
        (call::CHANGE_SETTING, &[Is(3), Is(0xC), Is(!0), Is(0xF0)]),
        (call::CHANGE_SETTING, &[Is(3), Is(0xC), Is(!0x80), Is(1)]),
        (call::GET_SETTING, &[Is(3), Is(0xC), Is(out), Is(4), Is(0)]),
    ];
    assert_eq!(answers(&mut c, &calls), [status::SUCCESS; 3]);
    assert_eq!(c.k.r32(out), 0x71);
}

/// Sonic Generations shows a note about its rating only in North America. The
/// dashboard offers to install a disc only if it is for the console's region,
/// which it reads from the last of these places.
#[test]
fn programs_see_that_the_console_is_for_north_america() {
    let mut c = Console::new();
    let out = c.room(12);
    let calls: [(u32, &[Arg]); 3] = [
        (call::GET_SETTING, &[Is(2), Is(2), Is(out), Is(4), Is(0)]),
        (call::GET_SETTING, &[Is(2), Is(3), Is(out + 4), Is(2), Is(0)]),
        (call::GET_SETTING, &[Is(2), Is(4), Is(out + 8), Is(4), Is(0)]),
    ];
    assert_eq!(answers(&mut c, &calls), [status::SUCCESS; 3]);
    assert_eq!([c.k.r32(out), c.k.r16(out + 4) as u32, c.k.r32(out + 8)], [0x100, 0xFF, 1]);
    let region = c.k.variable(call::GAME_REGION);
    assert_eq!(c.k.r16(region), 0xFF, "programs read 16 bits");
    assert_eq!(c.k.r16(0x8E03_8602), 0xFF);
}

#[test]
fn programs_see_that_the_console_may_do_what_a_retail_one_may() {
    let mut c = Console::new();
    assert_eq!(c.k.r32(0x8E03_8614), 0x7_0000);
}

#[test]
fn programs_hear_what_turned_the_console_on() {
    for (cause, heard) in [(None, 0x11), (Some(0x30), 0x30)] {
        let mut c = Console::new();
        c.k.machine.soc.smc.cause = cause;
        let at = c.room(4);
        let mut p = Program::new();
        p.call(&c.k, call::POWER_UP_CAUSE, &[Is(at)]);
        c.start(0, 13, p);
        c.run();
        assert_eq!(c.k.bytes(at, 4), [heard, 0, 0, 0]);
    }
}

#[test]
fn what_an_obscured_key_locks_it_opens() {
    let mut c = Console::new();
    let (key, obscured, first) = (c.room(0x10), c.room(0x10), c.room(0x10));
    let (open, locked, again) = (c.room(0x20), c.room(0x20), c.room(0x20));
    let bytes: Vec<u8> = (0..0x30).collect();
    c.k.write(key, &bytes[..0x10]);
    c.k.write(open, &bytes[0x10..]);
    let mut p = Program::new();
    p.call(&c.k, call::OBSCURE_KEY, &[Is(key), Is(obscured)]);
    for (from, to, locks) in [(open, locked, 1), (locked, again, 0)] {
        // Each step changes what the first block is mixed with.
        for i in 0..4 {
            p.put(first + 4 * i, 0);
        }
        p.call(&c.k, call::AES_USING_KEY, &[Is(obscured), Is(from), Is(0x20), Is(to), Is(first), Is(locks)]);
    }
    c.start(0, 13, p);
    c.run();
    assert_ne!(c.k.bytes(obscured, 0x10), bytes[..0x10]);
    assert_ne!(c.k.bytes(locked, 0x20), bytes[0x10..]);
    assert_eq!(c.k.bytes(again, 0x20), bytes[0x10..]);
}
