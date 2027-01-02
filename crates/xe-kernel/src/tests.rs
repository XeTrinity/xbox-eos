//! Small programs that call the kernel, as games do.

use std::path::Path;
use std::time::{Duration, Instant};

mod states;

use crate::drive::tests::Folder;
use crate::files::{About, Data, Entry};
use crate::kernel::{Kernel, status};
use crate::memory;
use crate::modules::Module;
use crate::objects::{Body, types};
use crate::region::Region;
use crate::threads::{Start, State, THREAD_SIZE, Tls, kind};
use crate::update::Update;
use xe_machine::disc::{BLOCK, Disc};
use xe_machine::disc_volume::MAGIC;
use xe_machine::disk_image::{DiskImage, SECTOR};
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
    pub const LOAD_TITLE: u32 = 0x198;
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
    pub const OPEN_SOUND_STREAM: u32 = 0x224;
    pub const ALLOCATE_ENCRYPTED: u32 = 0x28A;
    pub const FREE_ENCRYPTED: u32 = 0x28B;
    pub const GET_SETTING: u32 = 0x10;
    pub const CHANGE_SETTING: u32 = 0x2BC;
    pub const END_POWER_LOSS: u32 = 0x2BA;
    pub const DISC_DRIVE_RESETS: u32 = 0x2C7;
    pub const ON_CONTROLLER_BETA: u32 = 0x387;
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
    let began = c.k.now();
    c.run();
    assert_eq!(results.map(|at| c.k.r32(at)), [status::SUCCESS, status::TIMEOUT]);
    let took = (c.k.now() - began) as i64;
    assert!((10 * MS..1000 * MS).contains(&took), "{took}");
}

#[test]
fn programs_see_the_controller_while_it_is_there() {
    const PAD: u32 = 0x2000_0000;
    let mut c = Console::new();
    c.k.machine.soc.usb.plug(false);
    let nothing = c.code(&[0x4E80_0020]);
    let mut p = Program::new();
    p.call(&c.k, call::ON_BINDING, &[Is(nothing)]);
    c.start(0, 13, p);
    c.run();
    let read = |c: &mut Console, pad: u32| {
        let (short, result, changes, state, zero) = (c.room(8), c.room(4), c.room(4), c.room(12), c.room(4));
        // As long as it takes to notice.
        c.k.w64(short, -100_000i64 as u64);
        c.k.w32(zero, 1);
        let mut p = Program::new();
        p.call(&c.k, call::DELAY, &[Is(1), Is(0), Is(short)]);
        p.call(&c.k, call::READ_PAD, &[Is(pad), Is(changes), Is(state), Is(zero)]);
        p.keep(result);
        c.start(3, 13, p);
        c.run();
        let state = [0, 4, 8].map(|i| c.k.r32(state + i));
        (c.k.r32(result), c.k.r32(changes), state, c.k.r32(zero))
    };
    let none = (status::DEVICE_NOT_CONNECTED, 0, [0; 3], 1);
    assert_eq!(read(&mut c, PAD), none);
    c.k.machine.soc.usb.plug(true);
    c.k.machine.soc.usb.pad.set(0x1000, [0x12, 0xFF], [1, -2, 3, -4]);
    let state = [0x1000_12FF, 0x0001_FFFE, 0x0003_FFFC];
    let (result, before, seen, zero) = read(&mut c, PAD);
    assert_eq!((result, seen, zero), (status::SUCCESS, state, 0));
    c.k.machine.soc.usb.pad.set(0, [0; 2], [0; 4]);
    assert_eq!(read(&mut c, PAD), (status::SUCCESS, before + 1, [0; 3], 0));
    assert_eq!(read(&mut c, PAD + 1), none);
    c.k.machine.soc.usb.plug(false);
    assert_eq!(read(&mut c, PAD), none);
}

/// What the console's own kernel answers with a wired controller.
#[test]
fn programs_get_a_controllers_report_as_it_came() {
    const PAD: Arg = Is(0x2000_0000);
    const RECEIVE: Arg = Is(0);
    const SEND: Arg = Is(1);
    let mut c = Console::new();
    let (nothing, report) = (c.code(&[0x4E80_0020]), c.room(0x28));
    answers(&mut c, &[(call::ON_BINDING, &[Is(nothing)])]);
    let ask: &[(u32, &[Arg])] = &[
        (call::RAW_PAD, &[PAD, Is(0), RECEIVE, Is(report)]),
        (call::RAW_PAD, &[PAD, Is(0), SEND, Is(report)]),
        (call::RAW_PAD, &[PAD, Is(1), RECEIVE, Is(report)]),
        (call::STAY_ON, &[PAD]),
        (call::READ_KEYBOARD, &[PAD, Is(report)]),
    ];
    c.k.machine.soc.usb.plug(false);
    c.k.fill(report, 0x28, 0xEE);
    let none = status::DEVICE_NOT_CONNECTED;
    assert_eq!(answers(&mut c, ask), [none, none, none, status::UNSUCCESSFUL, status::NO_INPUT]);
    assert_eq!(c.k.r32(report), 0xEEEE_EEEE);

    c.k.machine.soc.usb.plug(true);
    c.k.machine.soc.usb.pad.set(0x1000, [0x12, 0xFF], [1, -2, 3, -4]);
    // As long as it takes to notice.
    let short = c.room(8);
    c.k.w64(short, -100_000i64 as u64);
    answers(&mut c, &[(call::DELAY, &[Is(1), Is(0), Is(short)])]);
    // How much there is room for.
    c.k.w8(report + 0x20, 0x18);
    let bad = status::UNSUCCESSFUL;
    assert_eq!(answers(&mut c, ask), [0, 0, bad, bad, status::NO_INPUT]);
    let words = (0..10).map(|i| c.k.r32(report + 4 * i)).collect::<Vec<_>>();
    assert_eq!(words[..7], [0x0014_0010, 0x12FF_0100, 0xFEFF_0300, 0xFCFF_0000, 0, 0, 0xEEEE_EEEE]);
    assert_eq!(words[8], 0x18EE_EEEE);
    assert_eq!(words[9], 1, "how often it changed");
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
fn a_title_that_ends_leaves_the_sound_decoder_to_the_next() {
    const MOST: usize = 320;
    let mut c = Console::new();
    let out = Is(c.room(4));
    let all = vec![(call::OPEN_SOUND_STREAM, std::slice::from_ref(&out)); MOST + 1];
    let given = answers(&mut c, &all);
    assert_eq!((given[MOST - 1], given[MOST]), (status::SUCCESS, status::NO_MEMORY));
    crate::calls::forget_title(&mut c.k);
    assert_eq!(answers(&mut c, &all[..1]), [status::SUCCESS]);
}

#[test]
fn programs_find_the_sound_decoders_streams_before_they_open_one() {
    let mut c = Console::new();
    let first = c.k.machine.soc.xma.read(xe_machine::xma::BASE);
    let out = c.room(4);
    for n in 0..3 {
        assert_eq!(answers(&mut c, &[(call::OPEN_SOUND_STREAM, &[Is(out)])]), [status::SUCCESS]);
        let at = memory::physical_of(c.k.r32(out));
        assert_eq!(at.wrapping_sub(first), 64 * n, "stream {n} is at {at:#x}, the first at {first:#x}");
    }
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
    let began = c.k.now();
    c.run();
    let [first, second] = times.map(|at| c.k.r64(at) - began);
    let now = c.k.now() - began;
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

/// A driver whose files hold at every offset the offset itself. Like those of
/// games it moves a file on by itself.
fn counting_driver(c: &mut Console) -> u32 {
    const KINDS: u32 = 11;
    const READ: u32 = 2;
    // mr r30, r4 / mr r3, r30
    const KEEP: u32 = 0x7C9E_2378;
    const TAKE: u32 = 0x7FC3_F378;
    let answers = |c: &Console, more: &dyn Fn(&mut Program)| {
        let mut p = Program::new();
        p.code.push(KEEP);
        p.set(12, 0);
        p.store(12, 0x10, 30);
        p.store(12, 0x14, 30);
        more(&mut p);
        p.code.push(TAKE);
        p.set(4, 0);
        p.go(&c.k, call::COMPLETE_REQUEST);
        p.set(3, 0);
        p.end()
    };
    let agrees = answers(c, &|_| ());
    let agrees = c.code(&agrees);
    let reads = answers(c, &|p| {
        // The part for the driver has the size, the offset and the file.
        p.load(11, 0x50, 30);
        p.load(10, 4, 11);
        p.load(9, 0x10, 11);
        p.load(8, 0x18, 11);
        p.load(7, 0x1C, 30);
        p.store(9, 0, 7);
        p.store(10, 0x14, 30);
        // add r9, r9, r10
        p.code.push(0x7D29_5214);
        p.store(12, 0x14, 8);
        p.store(9, 0x18, 8);
    });
    let reads = c.code(&reads);
    let driver = c.room(0xC + 4 * KINDS);
    for kind in 0..KINDS {
        c.k.w32(driver + 0xC + 4 * kind, if kind == READ { reads } else { agrees });
    }
    driver
}

#[test]
fn files_of_a_programs_driver_are_read_one_part_after_the_other() {
    const READS: u32 = 0x8010_0000;
    const WAIT_QUIETLY: u32 = 0x20;
    let mut c = Console::new();
    let driver = counting_driver(&mut c);
    let (device, path) = (c.text("\\Device\\Mine"), c.text("\\Device\\Mine\\file"));
    let attributes = c.room(0xC);
    c.k.words(attributes, &[0, path, 0x40]);
    let (made, handle, result) = (c.room(4), c.room(4), c.room(8));
    let parts = [c.room(0x20), c.room(0x20), c.room(0x20)];
    let kind = 7;
    let mut p = Program::new();
    p.call(&c.k, call::CREATE_DEVICE, &[Is(driver), Is(0), Is(device), Is(kind), Is(0), Is(made)]);
    p.call(&c.k, call::OPEN_FILE, &[Is(handle), Is(READS), Is(attributes), Is(result), Is(1), Is(WAIT_QUIETLY)]);
    for buffer in parts {
        p.call(&c.k, call::READ_FILE, &[At(handle), Is(0), Is(0), Is(0), Is(result), Is(buffer), Is(0x20), Is(0)]);
    }
    p.call(&c.k, call::CLOSE, &[At(handle)]);
    c.start(4, 13, p);
    c.run();
    assert_eq!(parts.map(|at| c.k.r32(at)), [0, 0x20, 0x40]);
    assert_eq!([c.k.r32(result), c.k.r32(result + 4)], [status::SUCCESS, 0x20]);
    assert!(c.k.handles.is_empty());
}

#[test]
fn calls_that_worked_say_so() {
    let mut c = Console::new();
    let (data, sizes) = (c.room(0x100), c.room(0x10));
    let calls: [(u32, &[Arg]); 5] = [
        (call::END_POWER_LOSS, &[Is(data)]),
        (call::DISC_DRIVE_RESETS, &[Is(data)]),
        (call::MULTICAST, &[Is(data)]),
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
fn the_betas_from_16091_to_16133_can_name_a_callback_that_others_do_not_have() {
    let mut c = Console::new();
    c.k.update.version = 16091 << 8;
    let (callback, done) = (c.room(4), c.room(4));
    let mut p = Program::new();
    p.call(&c.k, call::ON_CONTROLLER_BETA, &[Is(callback)]);
    p.put(done, 1);
    c.start(0, 13, p);
    c.run();
    assert_eq!(c.k.r32(done), 1);
}

#[test]
fn objects_can_be_asked_what_they_are_like() {
    const DUE: i64 = -100_000;
    let mut c = Console::new();
    let handles: [u32; 5] = std::array::from_fn(|_| c.room(4));
    let [event, mutant, semaphore, queue, timer] = handles;
    let (due, out) = (c.room(8), c.room(0x60));
    c.k.w64(due, DUE as u64);
    let calls: [(u32, &[Arg]); 13] = [
        (call::CREATE_EVENT, &[Is(event), Is(0), Is(1), Is(1)]),
        (call::CREATE_MUTANT, &[Is(mutant), Is(0), Is(1)]),
        (call::CREATE_SEMAPHORE, &[Is(semaphore), Is(0), Is(3), Is(7)]),
        (call::CREATE_COMPLETION, &[Is(queue), Is(0), Is(0), Is(0)]),
        (call::CREATE_TIMER, &[Is(timer), Is(0), Is(1)]),
        (call::SET_COMPLETION, &[At(queue), Is(1), Is(2), Is(3), Is(4)]),
        (call::NT_SET_TIMER, &[At(timer), Is(due), Is(0), Is(0), Is(0), Is(0), Is(0), Is(0)]),
        (call::QUERY_EVENT, &[At(event), Is(out)]),
        (call::QUERY_MUTANT, &[At(mutant), Is(out + 0x10)]),
        (call::QUERY_SEMAPHORE, &[At(semaphore), Is(out + 0x20)]),
        (call::QUERY_COMPLETION, &[At(queue), Is(out + 0x30)]),
        (call::QUERY_TIMER, &[At(timer), Is(out + 0x40)]),
        (call::QUERY_TIMER, &[At(event), Is(out + 0x50)]),
    ];
    let got = answers(&mut c, &calls);
    assert_eq!(got[..12], [status::SUCCESS; 12]);
    assert_eq!(got[12], status::OBJECT_TYPE_MISMATCH);
    // It goes off by itself and is set.
    assert_eq!([c.k.r32(out), c.k.r32(out + 4)], [1, 1]);
    // It is taken, by the one that asks.
    assert_eq!([c.k.r32(out + 0x10), c.k.r8(out + 0x14).into()], [0, 1]);
    assert_eq!([c.k.r32(out + 0x20), c.k.r32(out + 0x24)], [3, 7]);
    assert_eq!(c.k.r32(out + 0x30), 1);
    let left = c.k.r64(out + 0x40) as i64;
    assert!((0..=-DUE).contains(&left), "{left}");
    assert_eq!(c.k.r8(out + 0x48), 0);
}

#[test]
fn a_console_has_been_on_for_a_while_when_its_system_starts() {
    const SECOND: u64 = 10_000_000;
    let mut c = Console::new();
    let (at, on, date) = (c.room(8), c.k.now(), c.k.date());
    assert!(on >= 5 * SECOND, "xam gives a drive for HD DVDs until then: {on}");
    assert_eq!(date, 11_644_473_600 * SECOND, "1970, as it was told");
    let got = answers(&mut c, &[(call::INTERRUPT_TIME, &[]), (call::SYSTEM_TIME, &[Is(at)])]);
    for (start, told) in [(on, got[0] as u64), (date, c.k.r64(at))] {
        assert!((start..start + SECOND / 10).contains(&told), "{start} {told}");
    }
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
fn programs_are_told_about_pictures_until_they_have_enough() {
    let mut c = Console::new();
    // It counts, keeps the size of the record and the width, and answers how
    // many more it wants: lwz r5, 0(r4); addi r5, r5, 1; stw r5, 0(r4);
    // lwz r6, 0(r3); stw r6, 4(r4); lwz r7, 8(r4); subf r3, r5, r7; blr
    let count = [0x80A4_0000, 0x38A5_0001, 0x90A4_0000, 0x80C3_0000, 0x90C4_0004, 0x80E4_0008, 0x7C65_3850, 0x4E80_0020];
    let count = c.code(&count);
    for (wanted, told, last) in [(100, 15, 640), (7, 7, 1280)] {
        let seen = c.room(0xC);
        c.k.w32(seen + 8, wanted);
        assert_eq!(answers(&mut c, &[(call::ENUMERATE_MODES, &[Is(count), Is(seen)])]), [status::SUCCESS]);
        assert_eq!([c.k.r32(seen), c.k.r32(seen + 4)], [told, 0x16 << 16 | last]);
    }
}

/// As a dashboard changes it: ask for a size, keep it as a setting, set it.
#[test]
fn the_picture_has_the_size_that_was_chosen() {
    const HDMI_SIZE: [Arg; 2] = [Is(3), Is(0x13)];
    let mut c = Console::new();
    let [mode, real, info, about, rate] = std::array::from_fn(|_| c.room(0x60));
    let mut try_size = |width: u32, height: u32, which: u32, hertz: f64| {
        c.k.w8(about + 0xC, which as u8);
        c.k.w64(rate, hertz.to_bits());
        let taken = c.room(4);
        let mut p = Program::new();
        p.set(11, rate);
        // lfd f1, 0(r11)
        p.code.push(0xC82B_0000);
        p.call(&c.k, call::ASK_FOR_MODE, &[Is(width), Is(height), Is(0), Is(2), Is(about)]);
        p.keep(taken);
        p.call(&c.k, call::QUERY_MODE, &[Is(mode)]);
        p.call(&c.k, call::QUERY_REAL_MODE, &[Is(real)]);
        p.call(&c.k, call::SET_MODE, &[Is(0x4000_0000)]);
        p.call(&c.k, call::DISPLAY_INFORMATION, &[Is(info)]);
        c.start(0, 13, p);
        c.run();
        let mut size = |at| [c.k.r32(at), c.k.r32(at + 4)];
        let (mode_size, real_size) = (size(mode), size(real));
        (c.k.r32(taken), mode_size, real_size, c.k.r32(mode + 0x1C), c.k.r32(info))
    };
    let usual = (0, [1280, 720], [1280, 720], 0x4A, 0x500_02D0);
    assert_eq!(try_size(1920, 1080, 0, 59.94), (1, [1920, 1080], [1920, 1080], 0x8A, 0x780_0438));
    assert_eq!(try_size(1920, 1080, 1, 59.94).3, 0x94);
    // Programs draw 720p for these.
    assert_eq!(try_size(1440, 900, 0, 59.94), (1, [1280, 720], [1440, 900], 0x6A, 0x500_02D0));
    assert_eq!(try_size(1920, 1080, 2, 59.94), usual, "there is no third one");
    assert_eq!(try_size(1920, 1080, 0, 50.0), usual);
    assert_eq!(try_size(1234, 720, 0, 59.94), usual);
    assert_eq!(try_size(0, 0, 0, 0.0), (1, usual.1, usual.2, usual.3, usual.4), "back to the setting");

    let value = c.room(4);
    c.k.w32(value, 1024 << 16 | 768);
    let [category, setting] = HDMI_SIZE;
    let flags = answers(
        &mut c,
        &[(call::SET_SETTING, &[category, setting, Is(value), Is(4)]), (call::QUERY_MODE, &[Is(mode)]), (call::VIDEO_FLAGS, &[])],
    );
    assert_eq!((flags[2], c.k.r32(mode), c.k.r32(mode + 4)), (2, 1024, 768));

    // Two modes have 1080 lines, and the dashboard keeps the second one as -1080.
    for (kept, number) in [(0x0780_FBC8, 0x94), (0x0780_0438, 0x8A)] {
        c.k.w32(value, kept);
        let [category, setting] = HDMI_SIZE;
        answers(&mut c, &[(call::SET_SETTING, &[category, setting, Is(value), Is(4)]), (call::QUERY_MODE, &[Is(mode)])]);
        assert_eq!([0, 4, 0x1C].map(|at| c.k.r32(mode + at)), [1920, 1080, number], "{kept:#x}");
    }
}

/// The dashboard offers the choice for sizes that are not wide themselves.
#[test]
fn a_small_picture_is_wide_on_a_wide_screen() {
    const SIZE: u32 = 0x13;
    const VIDEO: u32 = 0xA;
    let mut c = Console::new();
    let (mode, value) = (c.room(0x60), c.room(4));
    for (size, video, wide) in [(640 << 16 | 480, 0, 0), (640 << 16 | 480, 0x1_0000, 1), (1280 << 16 | 720, 0, 1)] {
        for (setting, to) in [(SIZE, size), (VIDEO, video)] {
            c.k.w32(value, to);
            answers(&mut c, &[(call::SET_SETTING, &[Is(3), Is(setting), Is(value), Is(4)])]);
        }
        let flags = answers(&mut c, &[(call::QUERY_MODE, &[Is(mode)]), (call::VIDEO_FLAGS, &[])])[1];
        assert_eq!((c.k.r32(mode) << 16 | c.k.r32(mode + 4), c.k.r32(mode + 0xC), flags & 1), (size, wide, wide));
    }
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
fn programs_see_which_region_the_console_is_for() {
    for (region, standard) in [(Region::NORTH_AMERICA, 1), (JAPAN, 2), (EUROPE, 3)] {
        let mut c = Console::new();
        if region != Region::NORTH_AMERICA {
            c.k.set_region(region);
        }
        let (out, mode) = (c.room(12), c.room(48));
        let calls: [(u32, &[Arg]); 4] = [
            (call::GET_SETTING, &[Is(2), Is(2), Is(out), Is(4), Is(0)]),
            (call::GET_SETTING, &[Is(2), Is(3), Is(out + 4), Is(2), Is(0)]),
            (call::GET_SETTING, &[Is(2), Is(4), Is(out + 8), Is(4), Is(0)]),
            (call::QUERY_MODE, &[Is(mode)]),
        ];
        assert_eq!(answers(&mut c, &calls)[..3], [status::SUCCESS; 3]);
        let told = Region { television: c.k.r32(out), games: c.k.r16(out + 4), dvd: c.k.r32(out + 8) };
        assert_eq!(told, region);
        let variable = c.k.variable(call::GAME_REGION);
        assert_eq!(c.k.r32(variable), (region.games as u32) << 16, "programs read 16 bits");
        assert_eq!(c.k.r16(0x8E03_8602), region.games);
        assert_eq!(c.k.r32(mode + 0x18), standard);
    }
}

/// As a real kernel answers without the settings of a user. xam then goes by the
/// region: the initial setup of a Japanese console is in Japanese.
#[test]
fn a_console_that_nobody_has_set_up_has_no_language_or_country() {
    let mut c = Console::new();
    let out = c.room(8);
    c.k.fill(out, 8, 0xFF);
    let calls: [(u32, &[Arg]); 2] =
        [(call::GET_SETTING, &[Is(3), Is(9), Is(out), Is(4), Is(0)]), (call::GET_SETTING, &[Is(3), Is(0xE), Is(out + 4), Is(1), Is(0)])];
    assert_eq!(answers(&mut c, &calls), [status::SUCCESS; 2]);
    assert_eq!(c.k.bytes(out, 5), [0; 5]);
}

const EUROPE: Region = Region { games: 0x02FE, television: 0x300, dvd: 2 };
const JAPAN: Region = Region { games: 0x0101, television: 0x200, dvd: 2 };

/// What the real kernel answered for the same regions.
#[test]
fn a_title_for_other_regions_is_refused() {
    const EVERY: u32 = 0xFFFF_FFFF;
    const AMERICA: u32 = 0xFF;
    const ASIA_WITHOUT_JAPAN: u32 = 0xFE00;
    const AUSTRALIA: u32 = 0x1_0000;
    const NOWHERE: u32 = 0;
    let australia = Region { games: 0x0201, ..EUROPE };
    let cases = [
        (Region::NORTH_AMERICA, [EVERY, AMERICA].as_slice(), [ASIA_WITHOUT_JAPAN, AUSTRALIA, NOWHERE].as_slice()),
        (EUROPE, &[EVERY, 0xFF_0000, 0xFE_0000], &[AMERICA, AUSTRALIA, NOWHERE]),
        (australia, &[EVERY, 0xFF_0000, AUSTRALIA], &[AMERICA, 0xFE_0000]),
        (JAPAN, &[EVERY, 0xFF00, 0x100], &[AMERICA, ASIA_WITHOUT_JAPAN, AUSTRALIA]),
    ];
    for (region, started, refused) in cases {
        for (&allowed, starts) in started.iter().map(|a| (a, true)).chain(refused.iter().map(|a| (a, false))) {
            let mut c = Console::new();
            c.k.set_region(region);
            c.k.update.flash.insert("game.xex".into(), crate::modules::tests::title(0x8800_0000, allowed));
            let (path, handle) = (c.room(0x20), c.room(4));
            c.k.write(path, b"\\SystemRoot\\game.xex");
            let answer = answers(&mut c, &[(call::LOAD_TITLE, &[Is(path), Is(handle), Is(0), Is(0)])]);
            let is_there = c.k.module_named("game.xex").is_some();
            let expected = if starts { status::SUCCESS } else { 0xC005_0001 };
            assert_eq!((answer[0], is_there), (expected, starts), "{region:x?} {allowed:#x}: {:?}", c.k.log.last());
        }
    }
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

/// A blank drive that is gone after the test.
fn blank_drive(test: &str, make: impl Fn(&Path, u64) -> std::io::Result<()>) -> (Folder, DiskImage) {
    let folder = Folder::new(test);
    let path = folder.0.join("drive.img");
    make(&path, 8_000_000_000 / SECTOR as u64).unwrap();
    let disk = DiskImage::open(&path, false).unwrap();
    (folder, disk)
}

#[test]
fn a_part_of_a_drive_can_be_used_before_it_is_formatted() {
    const READ_AND_WRITE: u32 = 0xC010_0000;
    const WAIT_QUIETLY: u32 = 0x20;
    const DEVICE: u32 = 4;
    const DIVISION: u32 = 0x7_0042;
    const BOUNDS: u32 = 0x7_4004;
    let (_folder, disk) = blank_drive("blank", DiskImage::create);
    let mut c = Console::new();
    c.k.machine.soc.hdd.unit.image = Some(disk);
    let path = c.text("\\Device\\Harddisk0\\TitleURLCachePartition");
    let (attributes, handle) = (c.room(0xC), c.room(4));
    c.k.words(attributes, &[0, path, 0x40]);
    let (result, kind, bounds, data) = (c.room(8), c.room(8), c.room(0x10), c.room(0x200));
    c.k.fill(data, 0x200, 0xE5);
    let answers = [c.room(4), c.room(4), c.room(4), c.room(4), c.room(4)];
    let untouched = c.room(8);
    c.k.words(untouched, &[1, 2]);
    let mut p = Program::new();
    p.call(&c.k, call::OPEN_FILE, &[Is(handle), Is(READ_AND_WRITE), Is(attributes), Is(result), Is(3), Is(WAIT_QUIETLY)]);
    p.keep(answers[0]);
    p.call(&c.k, call::VOLUME, &[At(handle), Is(result), Is(kind), Is(8), Is(DEVICE)]);
    p.keep(answers[1]);
    for (what, out, room, result, answer) in [(BOUNDS, bounds, 0x10, result, answers[2]), (DIVISION, 0, 0, untouched, answers[3])] {
        // The last two are on the stack.
        for (at, v) in [(0x54, out), (0x5C, room)] {
            p.set(12, v);
            p.store(12, at, 1);
        }
        p.call(&c.k, call::CONTROL, &[At(handle), Is(0), Is(0), Is(0), Is(result), Is(what), Is(0), Is(0)]);
        p.keep(answer);
    }
    p.call(&c.k, call::WRITE_FILE, &[At(handle), Is(0), Is(0), Is(0), Is(result), Is(data), Is(0x200), Is(0)]);
    p.keep(answers[4]);
    p.call(&c.k, call::CLOSE, &[At(handle)]);
    c.start(0, 13, p);
    c.run();
    assert_eq!(answers.map(|at| c.k.r32(at)), [0, 0, 0, status::DISK_CORRUPT, 0]);
    assert_eq!([kind, bounds, bounds + 4, bounds + 8, bounds + 12].map(|at| c.k.r32(at)), [7, 1, 0x608_0000, 0, 0x200_0000]);
    assert_eq!([untouched, untouched + 4].map(|at| c.k.r32(at)), [1, 2], "what does not work is only in the result");
    let mut sector = [0; SECTOR];
    c.k.machine.soc.hdd.unit.image.as_mut().unwrap().read(0x1_0608_0000 / SECTOR as u64, &mut sector).unwrap();
    assert_eq!(sector, [0xE5; SECTOR]);
}

/// A disc with a game of two layers of `layer` blocks, which starts at block
/// `start`. Behind it is more, which the drive does not show with it.
fn game_disc(folder: &Folder, start: u32, layer: u32) -> Disc {
    const FIRST: u32 = 0x3_0000;
    const HASH: usize = 0x4CB;
    let game = start as usize * BLOCK;
    let mut image = vec![0; game + (2 * layer as usize + 10) * BLOCK];
    image[game + 32 * BLOCK..][..MAGIC.len()].copy_from_slice(MAGIC);
    let mut sector = [0; BLOCK];
    for (at, v) in [(4, FIRST + start), (12, FIRST + start + layer - 1), (0x100, 0x30)] {
        sector[at..at + 4].copy_from_slice(&v.to_be_bytes());
    }
    sector[0x108..0x11C].fill(0xAB);
    let hash = xe_crypto::sha1(&[&(HASH as u32).to_le_bytes(), &sector[..HASH]]);
    sector[HASH..HASH + 20].copy_from_slice(&hash);
    let path = folder.0.join(format!("{start}.iso"));
    std::fs::write(&path, image).unwrap();
    std::fs::write(path.with_extension("ss"), sector).unwrap();
    Disc::open(&path).unwrap()
}

/// The dashboard asks both when it installs a game.
#[test]
fn the_disc_drive_tells_how_a_disc_is_laid_out() {
    const READ: u32 = 0x8010_0000;
    const WAIT_QUIETLY: u32 = 0x20;
    const LAYOUT: u32 = 0x2_4090;
    const FORMAT: u32 = 0x2_40A8;
    const LAYER: u32 = 0x1010;
    let folder = Folder::new("disc-layout");
    for (start, kind, last) in [(0, 1, LAYER), (0x4100, 5, 0x10)] {
        let mut c = Console::new();
        c.k.machine.soc.dvd.unit.disc = Some(game_disc(&folder, start, LAYER));
        let path = c.text("\\Device\\CdRom0");
        let (attributes, handle, result) = (c.room(0xC), c.room(4), c.room(8));
        c.k.words(attributes, &[0, path, 0x40]);
        let (layout, format) = (c.room(0x28), c.room(0x10));
        let answers = [c.room(4), c.room(4), c.room(4)];
        let mut p = Program::new();
        p.call(&c.k, call::OPEN_FILE, &[Is(handle), Is(READ), Is(attributes), Is(result), Is(3), Is(WAIT_QUIETLY)]);
        p.keep(answers[0]);
        for (what, out, room, answer) in [(LAYOUT, layout, 0x28, answers[1]), (FORMAT, format, 0x10, answers[2])] {
            // The last two are on the stack.
            for (at, v) in [(0x54, out), (0x5C, room)] {
                p.set(12, v);
                p.store(12, at, 1);
            }
            p.call(&c.k, call::CONTROL, &[At(handle), Is(0), Is(0), Is(0), Is(result), Is(what), Is(0), Is(0)]);
            p.keep(answer);
        }
        c.start(0, 13, p);
        c.run();
        assert_eq!(answers.map(|at| c.k.r32(at)), [status::SUCCESS; 3]);
        assert_eq!([0, 0xC, 0x10, 0x14].map(|i| c.k.r32(layout + i)), [0x30, LAYER, last, 0xABAB_ABAB]);
        assert_eq!(c.k.r16(layout + 4), kind);
        assert_eq!([0, 4, 8, 12].map(|i| c.k.r32(format + i)), [2, 2, 4, 0]);
    }
}

#[test]
fn the_disc_drive_checks_a_disc_that_is_mounted() {
    const DISMOUNT: u32 = 0x3D;
    const ASK: u32 = 0x4B;
    const FORGET: u32 = 0x2_40E0;
    const CHECK: u32 = 0x2_4080;
    const KIND: u32 = 0x2_40CC;
    const LAYOUT: u32 = 0x2_4090;
    let folder = Folder::new("disc-check");
    let mut c = Console::new();
    c.k.machine.soc.dvd.unit.disc = Some(game_disc(&folder, 0, 20));
    let (name, drive) = (c.text("\\Device\\CdRom0"), c.k.names["\\device\\cdrom0"]);
    let kinds = [c.room(4), c.room(4), c.room(4)];
    let kind = |at| (ASK, [KIND, drive, 0, 0, at, 4, 0]);
    let send = |what| (ASK, [what, drive, 0, 0, 0, 0, 0]);
    let dismount = (DISMOUNT, [name, 0, 0, 0, 0, 0, 0]);
    let run = |c: &mut Console, calls: &[(u32, [u32; 7])]| {
        let calls: Vec<_> = calls.iter().map(|(call, args)| (*call, args.map(Is))).collect();
        answers(c, &calls.iter().map(|(call, args)| (*call, &args[..])).collect::<Vec<_>>())
    };

    c.k.open("\\Device\\CdRom0").unwrap();
    let given = run(&mut c, &[kind(kinds[0]), send(FORGET), kind(kinds[1]), send(LAYOUT), dismount, dismount]);
    assert_eq!(given, [0, 0, 0, status::NOT_CHECKED, 0, status::NOT_MOUNTED]);
    c.k.open("\\Device\\CdRom0").unwrap();
    assert_eq!(run(&mut c, &[kind(kinds[2]), send(LAYOUT)]), [0, 0]);
    assert_eq!(kinds.map(|at| c.k.r32(at)), [3, 0, 3]);
    assert_eq!(run(&mut c, &[send(FORGET), send(CHECK), send(LAYOUT)]), [0, 0, 0]);

    c.k.machine.soc.dvd.unit.disc = None;
    assert_eq!(run(&mut c, &[kind(kinds[0]), send(FORGET), send(CHECK), send(LAYOUT)]), [0, 0, status::NO_MEDIA, status::NOT_CHECKED]);
    assert_eq!(c.k.r32(kinds[0]), 0);
    let sense = c.room(18);
    assert_eq!(run(&mut c, &[(ASK, [0x2_40E4, drive, 0, 0, sense, 18, 0])]), [0]);
    assert_eq!(c.k.bytes(sense, 3), [0x70, 0, 5]);
    assert!(c.k.open("\\Device\\CdRom0").is_ok(), "the drive is there without a disc");
    assert_eq!(c.k.open("\\Device\\CdRom0\\").err(), Some(status::NO_MEDIA));
}

/// What a console answers without a hard drive.
#[test]
fn programs_are_told_why_there_is_no_file() {
    let mut c = Console::new();
    c.k.link("\\??\\D:", "\\Device\\Flash");
    for (path, why) in [
        ("\\Device\\Nope", status::OBJECT_NAME_NOT_FOUND),
        ("\\Device\\Nope\\x", status::OBJECT_PATH_NOT_FOUND),
        ("\\??\\Q:", status::OBJECT_NAME_NOT_FOUND),
        ("\\??\\Q:\\x", status::OBJECT_PATH_NOT_FOUND),
        ("\\Nope", status::OBJECT_NAME_NOT_FOUND),
        ("\\Nope\\x", status::OBJECT_PATH_NOT_FOUND),
        ("\\Device\\Harddisk0", status::OBJECT_TYPE_MISMATCH),
        ("\\Device\\Harddisk0\\Nope\\x", status::OBJECT_PATH_NOT_FOUND),
        ("\\Device\\Harddisk0\\Partition1\\x", status::NO_SUCH_DEVICE),
        ("\\Device\\HddVdRom\\x", status::DEVICE_NOT_READY),
        ("\\Device\\Mu0\\x", status::DEVICE_REMOVED),
        ("\\??\\D:\\nope", status::OBJECT_NAME_NOT_FOUND),
        ("\\??\\D:\\nope\\x", status::OBJECT_NAME_INVALID),
    ] {
        assert_eq!(c.k.open(path).err(), Some(why), "{path}");
    }
}

#[test]
fn programs_get_a_name_with_one_byte_for_each_letter() {
    let mut c = Console::new();
    let at = c.room(0x60);
    c.k.put_entry(at, &Entry { name: "Caf\u{E9}".into(), about: About { unit: 1, ..About::default() } });
    assert_eq!(c.k.r32(at + 0x3C), 4);
    assert_eq!(c.k.bytes(at + 0x40, 5), b"Caf\xE9\0");
}

#[test]
fn nothing_on_a_disc_can_be_opened_to_change_it() {
    const NONE: u32 = 0x8010_0000;
    let folder = Folder::new("disc-changes");
    let mut c = Console::new();
    c.k.machine.soc.dvd.unit.disc = Some(game_disc(&folder, 0, 20));
    let mut open = |path: &str, access: u32, disposition: u32| {
        let (name, attributes, handle, result) = (c.text(path), c.room(0xC), c.room(4), c.room(8));
        c.k.words(attributes, &[0, name, 0x40]);
        let mut p = Program::new();
        // The last one is on the stack.
        p.set(12, 0x20);
        p.store(12, 0x54, 1);
        let args = [handle, access, attributes, result, 0, 0x80, 3, disposition].map(Is);
        p.call(&c.k, call::CREATE_FILE, &args);
        p.keep(result);
        c.start(0, 13, p);
        c.run();
        c.k.r32(result)
    };
    for changes in [0x4010_0000, 0x1010_0000, 0x10_0002, 0x10_0004, 0x10_0010, 0x10_0040, 0x10_0100, 0x11_0000, 0x14_0000] {
        assert_eq!(open("\\Device\\CdRom0\\nope", changes, 1), status::ACCESS_DENIED, "{changes:#x}");
    }
    for (disposition, answer) in [0, 1, 2, 3, 4, 5].into_iter().zip([true, false, true, false, true, true]) {
        let given = ["\\Device\\CdRom0\\nope", "\\Device\\Flash\\nope"].map(|path| open(path, NONE, disposition));
        assert_eq!(given, [if answer { status::ACCESS_DENIED } else { status::OBJECT_NAME_NOT_FOUND }; 2], "{disposition}");
    }
}

/// The answers are those of a console. xam puts the folder of a program in
/// front of a name for which there is none.
#[test]
fn programs_can_ask_what_a_name_stands_for() {
    const TRANSLATE: u32 = 0x113;
    const DOS_DEVICES: u32 = 0xFFFF_FFFD;
    let mut c = Console::new();
    c.k.link("\\??\\D:", "\\Device\\Flash");
    let mut ask = |root: u32, name: &str, room: u32| {
        let (name, attributes, out, text) = (c.text(name), c.room(0xC), c.room(8), c.room(0x40));
        c.k.words(attributes, &[root, name, 0x40]);
        c.k.words(out, &[room, text]);
        c.k.fill(text, 0x40, 0xEE);
        let given = answers(&mut c, &[(TRANSLATE, &[Is(attributes), Is(out)])])[0];
        let length = c.k.r16(out) as u32;
        assert_eq!(c.k.bytes(text + length, 1), [0xEE], "no zero follows");
        (given, String::from_utf8(c.k.bytes(text, length as usize)).unwrap())
    };
    for (name, path) in [
        ("\\??\\d:\\X\\y", "\\Device\\Flash\\X\\y"),
        ("\\??\\D:\\", "\\Device\\Flash"),
        ("\\SystemRoot\\x.xex", "\\Device\\Flash\\x.xex"),
        ("\\Device\\CdRom0\\", "\\Device\\CdRom0"),
        ("\\Device\\Harddisk0\\Partition1\\x", "\\Device\\Harddisk0\\Partition1\\x"),
        ("\\Device\\Mu0\\x", "\\Device\\Mu0\\x"),
        ("\\??\\", "\\??"),
    ] {
        assert_eq!(ask(0, name, 0x40), (0, path.into()));
    }
    for (name, directory) in
        [("\\??\\a.xex", "\\??"), ("\\Device\\Nope", "\\Device"), ("\\Device\\Harddisk0\\Nope\\x", "\\Device\\Harddisk0")]
    {
        assert_eq!(ask(0, name, 0x40), (status::OBJECT_NAME_NOT_FOUND, directory.into()));
    }
    assert_eq!(ask(DOS_DEVICES, "D:\\x", 0x40), (0, "\\Device\\Flash\\x".into()));
    assert_eq!(ask(DOS_DEVICES, "a.xex", 0x40), (status::OBJECT_NAME_NOT_FOUND, String::new()));
    assert_eq!(ask(0, "\\SystemRoot", 8), (0, "\\Device\\".into()));
}

#[test]
fn a_disc_is_as_large_as_its_security_sector_says() {
    const LAYER: u32 = 20;
    let folder = Folder::new("disc-size");
    let mut c = Console::new();
    c.k.machine.soc.dvd.unit.disc = Some(game_disc(&folder, 0, LAYER));
    let blocks = 2 * LAYER as usize;
    assert_eq!(c.k.room("\\device\\cdrom0\\").map(|r| r.units), Ok(blocks as u64));
    let whole = c.k.open("\\Device\\CdRom0").unwrap();
    assert_eq!(whole.about.size, (blocks * BLOCK) as u64);
    let data = c.k.read_file(&whole.data, &whole.about, 0, 50 * BLOCK).unwrap();
    assert_eq!(data.len(), blocks * BLOCK);
}

#[test]
fn programs_are_told_about_usb_drives_that_come_and_go() {
    let (folder, disk) = blank_drive("news", DiskImage::create_usb);
    let mut c = Console::new();
    let told = c.room(0xC);
    let [came, went] = [1, 2].map(|change| told + 4 * change);
    // Keeps the change in the word with that number:
    // slwi r12, r4, 2; stwx r4, r12, r11
    let mut p = Program::new();
    p.set(11, told);
    p.code.extend([0x548C_103A, 0x7C8C_592E]);
    let listener = c.code(&p.end());
    let records = [c.room(0x20), c.room(0x20), c.room(0x20)];
    let answers = [c.room(4), c.room(4), c.room(4)];
    let next = |p: &mut Program, k: &Kernel, i: usize| {
        p.call(k, call::NEXT_DRIVE, &[Is(records[i])]);
        p.keep(answers[i]);
    };
    let mut p = Program::new();
    p.call(&c.k, call::ON_DRIVES, &[Is(listener)]);
    p.until(came, |_| ());
    next(&mut p, &c.k, 0);
    next(&mut p, &c.k, 1);
    let asked = c.room(4);
    p.put(asked, 1);
    p.until(went, |_| ());
    next(&mut p, &c.k, 2);
    c.start(0, 13, p);
    assert!(matches!(c.k.run(1_000_000, &[]), Stop::Limit));
    c.k.machine.soc.usb.disks[0].image = Some(disk);
    while c.k.r32(asked) == 0 {
        assert!(matches!(c.k.run(100_000, &[]), Stop::Limit));
    }
    c.k.machine.soc.usb.disks[0].image = None;
    c.run();
    assert_eq!(answers.map(|at| c.k.r32(at)), [status::SUCCESS, status::NO_MORE_ENTRIES, status::SUCCESS]);
    for (record, change) in [(records[0], 1), (records[2], 2)] {
        assert_eq!(c.k.counted(record + 8), b"\\Device\\Mass0");
        assert_eq!([c.k.r32(record + 0x10), c.k.r32(record + 0x14)], [change, 0x10]);
    }
    assert_eq!(c.k.open("\\Device\\Mass0").err(), Some(status::DEVICE_REMOVED));
    // It can be plugged in again.
    c.k.machine.soc.usb.disks[0].image = Some(DiskImage::open(&folder.0.join("drive.img"), false).unwrap());
    c.k.notice_drives();
    assert!(c.k.open("\\Device\\Mass0").is_ok());
}
