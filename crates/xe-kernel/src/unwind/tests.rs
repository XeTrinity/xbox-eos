//! Programs that have errors. What they are to do is what they did on the real
//! kernel.

use std::collections::HashMap;

use super::*;
use crate::objects::{Body, types};
use crate::threads::{Start, THREAD_SIZE, Tls};
use crate::update::Update;
use xe_cpu::asm::*;
use xe_machine::Stop;

const BASE: u32 = 0x8200_0000;
const SIZE: usize = 0x1_0000;
/// Where the image has its table of functions, those of their `__try` parts,
/// its data and its code.
const FUNCTIONS: u32 = 0x400;
const PARTS: u32 = 0x800;
const DATA: u32 = BASE + 0xC00;
const CODE: u32 = 0x1000;

/// What the program did, as one digit each.
const STEPS: u32 = DATA;
/// The last record a filter got, and what the program had where it went on:
/// r3, r30 and r31.
const SEEN: u32 = DATA + 0x10;
const CAUGHT: u32 = DATA + 0x40;
/// Set once an error in a handler has been raised.
const TWICE: u32 = DATA + 0x50;
/// The record of an error the program raises, and one for its handlers.
const RAISED: [u32; 2] = [DATA + 0x60, DATA + 0xC0];
const CONTEXT: u32 = BASE + 0x8000;

const CAPTURE: u32 = 0x119;
const RAISE: u32 = 0x136;
const UNWIND: u32 = 0x147;
const C_HANDLER: u32 = 0x1A5;

const ERROR: u32 = 0xE123_4567;
const ANOTHER: u32 = 0xE222_2222;

/// {start, end, filter or `__finally`, where to go on}, by name.
type Part = [&'static str; 4];

struct Program {
    k: Kernel,
    words: Vec<u32>,
    labels: HashMap<&'static str, u32>,
    branches: Vec<(usize, &'static str)>,
    /// {start, end, has a handler}
    functions: Vec<(u32, u32, bool)>,
    parts: Vec<Vec<Part>>,
}

impl Program {
    fn new() -> Self {
        let k = Kernel::new(Update::default(), 0).unwrap();
        Program { k, words: vec![], labels: HashMap::from([("", 0)]), branches: vec![], functions: vec![], parts: vec![] }
    }

    fn here(&self) -> u32 {
        BASE + CODE + 4 * self.words.len() as u32
    }

    fn label(&mut self, name: &'static str) {
        self.labels.insert(name, self.here());
    }

    fn add(&mut self, words: &[u32]) {
        self.words.extend(words);
    }

    fn set(&mut self, r: u32, v: u32) {
        self.add(&[lis(r, (v >> 16) as i16), ori(r, r, v as u16)]);
    }

    fn go(&mut self, to: &'static str) {
        self.branches.push((self.words.len(), to));
        self.add(&[b(0)]);
    }

    fn call(&mut self, to: &'static str) {
        self.branches.push((self.words.len(), to));
        self.add(&[bl(0)]);
    }

    fn call_kernel(&mut self, ordinal: u32) {
        let at = self.k.export(ordinal, true);
        self.set(12, at);
        self.add(&[mtctr(12), bctrl()]);
    }

    fn step(&mut self, digit: i16) {
        self.set(11, STEPS);
        self.add(&[lwz(10, 11, 0), mulli(10, 10, 16), addi(10, 10, digit), stw(10, 11, 0)]);
    }

    /// Raise an error with two arguments.
    fn raise(&mut self, record: u32, code: u32, flags: i16) {
        self.set(3, record);
        self.set(12, code);
        self.add(&[stw(12, 3, 0), li(12, flags), stw(12, 3, 4), li(12, 0), stw(12, 3, 8), li(12, 2), stw(12, 3, 0x10)]);
        self.call_kernel(RAISE);
    }

    /// A function with a frame and values of its own in r30 and r31.
    fn function(&mut self, name: &'static str, handler: Option<(u32, &[Part])>, body: impl FnOnce(&mut Self)) {
        if let Some((at, parts)) = handler {
            self.add(&[at, BASE + PARTS + 0x80 * self.parts.len() as u32]);
            self.parts.push(parts.to_vec());
        }
        self.label(name);
        let start = self.here();
        self.add(&[mflr(12), stw(12, 1, -8), std(30, 1, -0x18), std(31, 1, -0x10), stwu(1, 1, -0x70)]);
        let own = self.functions.len() as u32;
        self.set(30, 0x3000 + own);
        self.set(31, 0x3100 + own);
        body(self);
        self.add(&[addi(1, 1, 0x70), lwz(12, 1, -8), mtlr(12), ld(30, 1, -0x18), ld(31, 1, -0x10), blr()]);
        self.functions.push((start, self.here(), handler.is_some()));
    }

    /// The same with `__try` parts.
    fn guarded(&mut self, name: &'static str, parts: &[Part], body: impl FnOnce(&mut Self)) {
        let handler = self.k.export(C_HANDLER, true);
        self.function(name, Some((handler, parts)), body);
    }

    /// A filter without a frame, which nothing is known about.
    fn filter(&mut self, answer: i16) {
        self.label("filter");
        self.step(2);
        self.set(11, SEEN);
        self.add(&[lwz(9, 3, 0)]);
        for i in 0..8 {
            self.add(&[lwz(8, 9, 4 * i), stw(8, 11, 4 * i)]);
        }
        self.add(&[li(3, answer), blr()]);
    }

    fn finally(&mut self) {
        self.label("finally");
        self.step(3);
        self.add(&[blr()]);
    }

    fn caught(&mut self) {
        self.set(11, CAUGHT);
        self.add(&[stw(3, 11, 0), stw(30, 11, 4), stw(31, 11, 8)]);
        self.step(0xF);
    }

    /// `__try { inner(); step(1) } __except (filter()) { caught() }`
    fn main(&mut self) {
        self.guarded("main", &[["try", "tried", "filter", "caught"]], |p| {
            p.label("try");
            p.call("inner");
            p.step(1);
            p.label("tried");
            p.go("end");
            p.label("caught");
            p.caught();
            p.label("end");
        });
    }

    /// `__try { what() } __finally { finally() }`
    fn inner(&mut self, what: impl FnOnce(&mut Self)) {
        self.guarded("inner", &[["does", "did", "finally", ""]], |p| {
            p.label("does");
            what(p);
            p.add(&[nop()]);
            p.label("did");
        });
    }

    /// The whole program as a file.
    fn file(&mut self) -> Vec<u8> {
        const HEADER: u32 = 0x400;
        const SECURITY: u32 = 0x100;
        const FORMAT: u32 = 0x60;
        const PE: u32 = 0x40;
        let mut out = vec![0; HEADER as usize + SIZE];
        let mut put = |at: u32, words: &[u32]| {
            for (i, w) in words.iter().enumerate() {
                out[at as usize + 4 * i..][..4].copy_from_slice(&w.to_be_bytes());
            }
        };
        put(0, &[u32::from_be_bytes(*b"XEX2"), crate::xex::flags::TITLE, HEADER, 0, SECURITY, 2]);
        put(0x18, &[crate::xex::header::FILE_FORMAT, FORMAT, crate::xex::header::IMAGE_BASE, BASE]);
        put(FORMAT, &[8]);
        put(SECURITY + 4, &[SIZE as u32]);
        put(SECURITY + 0x110, &[BASE]);
        put(SECURITY + 0x180, &[1, 1 << 4]);

        for (i, to) in std::mem::take(&mut self.branches) {
            let by = self.labels[to].wrapping_sub(BASE + CODE + 4 * i as u32);
            self.words[i] |= by & 0x03FF_FFFC;
        }
        put(HEADER, &[u32::from_be_bytes(*b"MZ\0\0")]);
        put(HEADER + 0x3C, &[PE.swap_bytes()]);
        self.functions.sort();
        put(HEADER + PE + 0x78 + 24, &[FUNCTIONS.swap_bytes(), (8 * self.functions.len() as u32).swap_bytes()]);
        for (i, &(start, end, handler)) in (0..).zip(&self.functions) {
            const PROLOGUE: u32 = 5;
            let size = (end - start) / 4;
            put(HEADER + FUNCTIONS + 8 * i, &[start, PROLOGUE | size << 8 | 1 << 30 | (handler as u32) << 31]);
        }
        for (i, parts) in (0..).zip(&self.parts) {
            let words: Vec<u32> = parts.iter().flatten().map(|name| self.labels[name]).collect();
            put(HEADER + PARTS + 0x80 * i, &[&[parts.len() as u32], &words[..]].concat());
        }
        put(HEADER + CODE, &self.words);
        out
    }

    /// Run `main` until it ends or the machine stops. Returns the steps.
    fn run(&mut self) -> Result<u32, String> {
        self.run_in_parts(1_000_000, |_| ())
    }

    /// The same with something in between.
    fn run_in_parts(&mut self, instructions: u64, between: impl Fn(&mut Kernel)) -> Result<u32, String> {
        let file = self.file();
        self.k.load_program("test.xex", &file).unwrap();
        let kind = self.k.variable(types::THREAD);
        let at = self.k.create_object(kind, THREAD_SIZE, Body::Plain).unwrap();
        let start =
            Start { system: false, suspended: false, stack: 0x1_0000, pc: self.labels["main"], args: [0; 2], cpu: 0, tls: Tls::default() };
        assert!(self.k.start_thread(at, start));
        for _ in 0..100 {
            match self.k.run(instructions, &[]) {
                Stop::Halt(why) => return Err(why.to_string()),
                stop => assert!(matches!(stop, Stop::Limit), "{stop:?}"),
            }
            if !self.k.threads.contains_key(&at) {
                assert!(self.k.errors.handling.is_empty());
                return Ok(self.k.r32(STEPS));
            }
            between(&mut self.k);
        }
        panic!("the program does not end");
    }

    fn seen(&mut self) -> [u32; 7] {
        // {number, flags, another record, address, arguments...}
        std::array::from_fn(|i| self.k.r32(SEEN + 4 * i as u32))
    }

    fn caught_with(&mut self) -> [u32; 3] {
        std::array::from_fn(|i| self.k.r32(CAUGHT + 4 * i as u32))
    }
}

/// `main` with a filter that gives `answer`.
fn program(answer: i16, what: impl FnOnce(&mut Program)) -> Program {
    let mut p = Program::new();
    p.main();
    p.inner(what);
    p.filter(answer);
    p.finally();
    p
}

#[test]
fn an_error_ends_where_a_filter_wants_it() {
    let mut p = program(1, |p| p.raise(RAISED[0], ERROR, 0));
    assert_eq!(p.run(), Ok(0x23F));
    assert_eq!(p.seen()[..3], [ERROR, 0, 0]);
    // The function has its own registers again.
    assert_eq!(p.caught_with(), [ERROR, 0x3000, 0x3100]);
}

#[test]
fn using_an_address_without_memory_is_an_error_that_can_be_handled() {
    let write = |p: &mut Program| p.add(&[li(9, 0x10), stw(9, 9, 0)]);
    let read = |p: &mut Program| p.add(&[li(9, 0x10), lwz(9, 9, 0)]);
    let jump = |p: &mut Program| p.add(&[li(9, 0x10), mtctr(9), bctrl()]);
    for (what, is_write) in [(&read as &dyn Fn(&mut Program), 0), (&write, 1), (&jump, 0)] {
        let mut p = program(1, what);
        assert_eq!(p.run(), Ok(0x23F));
        let [code, flags, _, _, count, how, at] = p.seen();
        assert_eq!([code, flags, count, how, at], [code::ACCESS_VIOLATION, 0, 2, is_write, 0x10]);
        assert_eq!(p.caught_with(), [code::ACCESS_VIOLATION, 0x3000, 0x3100]);
    }
}

#[test]
fn an_error_nobody_wants_stops_the_machine() {
    let mut p = program(0, |p| p.add(&[li(9, 0x10), lwz(9, 9, 0)]));
    let why = p.run().unwrap_err();
    assert!(why.contains("nothing is at address 0x10\n"), "{why}");
    // As if nobody had been asked.
    let at = p.labels["does"] + 4;
    assert!(why.contains(&format!("({at:x})")), "{why}");
    assert_eq!(p.k.r32(STEPS), 2);
    let why = program(0, |p| p.raise(RAISED[0], ERROR, 0)).run().unwrap_err();
    assert!(why.contains("a program has error 0xe1234567"), "{why}");
}

#[test]
fn a_damaged_stack_stops_the_machine() {
    // The frame leads to itself, to one before it, and to nowhere.
    for to in [mr(9, 1), addi(9, 1, -0x20), li(9, 0x10)] {
        let mut p = program(1, |p| {
            // As if the function had called itself.
            let here = p.here();
            p.set(8, here);
            p.add(&[to, stw(8, 1, -8), stw(9, 1, 0)]);
            p.raise(RAISED[0], ERROR, 0);
        });
        p.functions[1].2 = false;
        let why = p.run().unwrap_err();
        assert!(why.contains("a program has error 0xe1234567"), "{why}");
        assert_eq!(p.k.r32(STEPS), 0);
    }
    // An unknown function that seems to have called itself.
    let mut p = Program::new();
    p.label("main");
    p.call("next");
    p.label("next");
    p.raise(RAISED[0], ERROR, 0);
    assert!(p.run().is_err());
}

#[test]
fn a_filter_can_have_the_program_go_on() {
    let mut p = program(-1, |p| p.raise(RAISED[0], ERROR, 0));
    assert_eq!(p.run(), Ok(0x21));
    // This one moves the program past the instruction.
    let mut p = Program::new();
    p.main();
    p.inner(|p| p.add(&[li(9, 0x10), lwz(9, 9, 0)]));
    p.label("filter");
    p.step(2);
    p.add(&[lwz(4, 3, 4), lwz(5, 4, context::PC as i16), addi(5, 5, 4), stw(5, 4, context::PC as i16), li(3, -1), blr()]);
    p.finally();
    assert_eq!(p.run(), Ok(0x21));
}

#[test]
fn going_on_after_a_final_error_is_an_error() {
    let mut p = program(-1, |p| p.raise(RAISED[0], ERROR, flags::FINAL as i16));
    let why = p.run().unwrap_err();
    assert!(why.contains("cannot go on from"), "{why}");
    assert_eq!(p.seen()[..2], [code::NOT_CONTINUABLE, flags::FINAL]);
}

#[test]
fn an_inner_filter_is_asked_first() {
    let build = |inner: i16| {
        let mut p = Program::new();
        p.main();
        p.guarded("inner", &[["does", "did", "own filter", "here"]], |p| {
            p.label("does");
            p.raise(RAISED[0], ERROR, 0);
            p.label("did");
            p.label("here");
            p.step(5);
        });
        p.label("own filter");
        p.step(4);
        p.add(&[li(3, inner), blr()]);
        p.filter(1);
        p
    };
    assert_eq!(build(0).run(), Ok(0x42F));
    assert_eq!(build(1).run(), Ok(0x451));
}

#[test]
fn a_finally_around_the_place_to_go_on_waits() {
    let mut p = Program::new();
    let parts = [["try", "tried", "finally", ""], ["try", "tried", "filter", "caught"], ["try", "end", "outer", ""]];
    p.guarded("main", &parts, |p| {
        p.label("try");
        p.raise(RAISED[0], ERROR, 0);
        p.label("tried");
        p.step(1);
        p.label("caught");
        p.caught();
        p.label("end");
    });
    p.filter(1);
    p.finally();
    p.label("outer");
    p.step(4);
    p.add(&[blr()]);
    assert_eq!(p.run(), Ok(0x23F));
}

/// Raise an error the first time a handler comes here.
fn fail_once(p: &mut Program) {
    p.set(11, TWICE);
    p.add(&[lwz(10, 11, 0), li(9, 1), stw(9, 11, 0), cmpwi(0, 10, 0), beq(0, 8)]);
    p.go("again");
    p.raise(RAISED[1], ANOTHER, 0);
    p.label("again");
}

#[test]
fn an_error_in_a_filter_is_handled_by_the_same_functions() {
    let mut p = Program::new();
    p.guarded("main", &[["try", "tried", "failing", "caught"]], |p| {
        p.label("try");
        p.call("inner");
        p.label("tried");
        p.label("caught");
        p.caught();
    });
    p.inner(|p| p.raise(RAISED[0], ERROR, 0));
    p.function("failing", None, |p| {
        p.add(&[mr(30, 3)]);
        fail_once(p);
        p.add(&[mr(3, 30)]);
        p.call("filter");
    });
    p.filter(1);
    p.finally();
    assert_eq!(p.run(), Ok(0x23F));
    assert_eq!(p.seen()[..2], [ANOTHER, flags::NESTED]);
    assert_eq!(p.caught_with(), [ANOTHER, 0x3000, 0x3100]);
}

#[test]
fn a_finally_with_an_error_is_not_done_again() {
    let mut p = Program::new();
    p.main();
    p.guarded("inner", &[["does", "did", "failing", ""]], |p| {
        p.label("does");
        p.raise(RAISED[0], ERROR, 0);
        p.label("did");
    });
    p.function("failing", None, |p| {
        p.step(3);
        fail_once(p);
    });
    p.filter(1);
    assert_eq!(p.run(), Ok(0x232F));
    assert_eq!(p.seen()[..2], [ANOTHER, flags::NESTED]);
    assert_eq!(p.caught_with(), [ANOTHER, 0x3000, 0x3100]);
}

/// The console goes on from a saved state of itself again and again, also while
/// filters and `__finally` are at work.
#[test]
fn errors_are_handled_the_same_after_a_state_was_loaded() {
    let mut p = Program::new();
    p.guarded("main", &[["try", "tried", "failing", "caught"]], |p| {
        p.label("try");
        p.call("inner");
        p.label("tried");
        p.label("caught");
        p.caught();
    });
    p.inner(|p| p.raise(RAISED[0], ERROR, 0));
    p.function("failing", None, |p| {
        p.add(&[mr(30, 3)]);
        fail_once(p);
        p.add(&[mr(3, 30)]);
        p.call("filter");
    });
    p.filter(1);
    p.finally();
    let seen = std::cell::Cell::new([0; 2]);
    let steps = p.run_in_parts(20, |k| {
        let mut state = Vec::new();
        k.save_state(&mut state).unwrap();
        let deep = k.errors.handling.values().map(Vec::len).max().unwrap_or(0);
        let [some, nested] = seen.get();
        seen.set([some + (deep > 0) as u32, nested + (deep > 1) as u32]);
        *k = Kernel::new(Update::default(), 0).unwrap();
        k.load_state(&mut &state[..]).unwrap();
    });
    assert_eq!(steps, Ok(0x23F));
    assert!(seen.get().iter().all(|&n| n > 0), "{seen:?}");
    assert_eq!(p.seen()[..2], [ANOTHER, flags::NESTED]);
    assert_eq!(p.caught_with(), [ANOTHER, 0x3000, 0x3100]);
}

#[test]
fn a_language_can_bring_its_own_handler() {
    let mut p = Program::new();
    p.function("handler", None, |p| {
        p.step(5);
        // When its function is left it has nothing to do.
        p.add(&[lwz(9, 3, record::FLAGS as i16), andi_(9, 9, flags::UNWINDING as u16), beq(0, 12), li(3, answer::SEARCH as i16)]);
        p.go("told");
        p.add(&[mr(5, 3), mr(3, 4), lwz(4, 6, dispatch::ENTRY as i16)]);
        // Its data is where to go on.
        p.add(&[lwz(4, 4, 0), lwz(4, 4, -4), lwz(4, 4, 4), li(6, 0x999)]);
        p.call_kernel(UNWIND);
        p.label("told");
    });
    let handler = p.labels["handler"];
    p.function("main", Some((handler, &[["caught", "", "", ""]])), |p| {
        p.call("inner");
        p.step(1);
        p.label("caught");
        p.caught();
    });
    p.inner(|p| p.raise(RAISED[0], ERROR, 0));
    p.finally();
    assert_eq!(p.run(), Ok(0x535F));
    assert_eq!(p.caught_with(), [0x999, 0x3001, 0x3101]);
}

#[test]
fn an_instruction_that_does_not_work_is_an_error_too() {
    use code::*;
    let cases = [
        (twi(6, 9, 0), Some(DIVISION_BY_ZERO)),
        (twi(5, 8, -1), Some(OVERFLOW)),
        (twi(4, 9, 0), Some(OUT_OF_BOUNDS)),
        (tw(4, 9, 9), Some(OUT_OF_BOUNDS)),
        (twi(31, 0, 25), Some(ASSERTION)),
        (0x8529_0000, Some(ILLEGAL_INSTRUCTION)),
        // A debugger would stop there. Without one they do nothing.
        (twi(31, 0, 22), None),
        (tw(31, 0, 0), None),
    ];
    for (instruction, code) in cases {
        let mut p = program(1, |p| p.add(&[li(9, 0), li(8, -1), instruction]));
        assert_eq!(p.run(), Ok(if code.is_some() { 0x23F } else { 1 }), "{instruction:#x}");
        if let Some(code) = code {
            let [is, _, _, _, count, word, _] = p.seen();
            assert_eq!([is, count, word], [code, 1, instruction]);
        }
        let mut p = program(0, |p| p.add(&[li(9, 0), li(8, -1), instruction]));
        assert_eq!(p.run().is_err(), code.is_some(), "{instruction:#x}");
    }
}

#[test]
fn a_thread_can_end_together_with_its_own_program() {
    const HANDLE_OF: u32 = 0x195;
    const UNLOAD_AND_END: u32 = 0x1A2;
    let mut p = Program::new();
    p.function("main", None, |p| {
        p.set(3, CAUGHT);
        for (i, part) in (0..).zip([*b"test", *b".xex"]) {
            p.set(12, u32::from_be_bytes(part));
            p.add(&[stw(12, 3, 4 * i)]);
        }
        p.set(4, TWICE);
        p.call_kernel(HANDLE_OF);
        p.set(3, TWICE);
        p.add(&[lwz(3, 3, 0), li(4, 5)]);
        // There is nothing left that this could return to.
        p.call_kernel(UNLOAD_AND_END);
    });
    p.run().unwrap();
    assert!(p.k.module_named("test.xex").is_none());
}

#[test]
fn a_program_can_look_at_its_registers() {
    let mut p = Program::new();
    p.function("main", None, |p| {
        p.set(9, 0x1234_5678);
        p.add(&[mtspr(1, 9)]);
        p.set(3, CONTEXT);
        p.call_kernel(CAPTURE);
        p.label("after");
    });
    p.run().unwrap();
    let after = p.labels["after"];
    let mut at = |o: u32| p.k.r32(CONTEXT + o);
    assert_eq!([at(context::FLAGS), at(context::LINK)], [context::ALL, after]);
    assert_eq!([at(context::GENERAL + 8 * 3 + 4), at(context::GENERAL + 8 * 31 + 4)], [CONTEXT, 0x3100]);
    assert_eq!(at(context::CONDITIONS + 4), 0x1234_5678 & 0xE000_007F);
}
