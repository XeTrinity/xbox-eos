//! What programs do about errors.

use super::Table;
use crate::after::After;
use crate::kernel::{Args, Kernel, Out};
use crate::unwind::{answer, context, dispatch, flags, record};

/// How a program tells a debugger what a thread is called: an error that only
/// the debugger looks at. The arguments are 0x1000, the name, and the thread's
/// number (documented by Microsoft, "Set a thread name in C/C++").
const THREAD_NAME: u32 = 0x406D_1388;
const CAPTURE: u32 = 0x119;

pub(super) const TABLE: Table = &[
    (0x01, "DbgBreakPoint", |_, _| Out::Stop("a program stopped for a debugger".into())),
    (0x52, "KeBugCheck", |_, a| give_up(a[0])),
    (0x53, "KeBugCheckEx", |_, a| give_up(a[0])),
    (CAPTURE, "RtlCaptureContext", |k, a| {
        // The place is in this function, and the link leads to the caller
        // (observed).
        let mut r = k.registers();
        r.pc = k.export(CAPTURE, true) + 4;
        k.write_context(a[0], &r);
        Out::Nothing
    }),
    (0x136, "RtlRaiseException", |k, a| {
        let code = k.r32(a[0]);
        if code == THREAD_NAME {
            let (name, id) = (k.r32(a[0] + record::ARGUMENTS + 4), k.r32(a[0] + record::ARGUMENTS + 8));
            let name = k.string(name);
            name_thread(k, id, name);
        }
        let why = format!("a program has error {code:#x}, which it does not handle");
        if k.raise(a[0], why.clone()) { Out::Nothing } else { Out::Stop(why) }
    }),
    (0x147, "RtlUnwind", |k, a| {
        // (frame, where to go on, record, value)
        if a[0] == 0 {
            return Out::Stop("leaving all functions of a thread is not written yet".into());
        }
        match k.unwind(a[0], a[1], a[2], a.long[3]) {
            Ok(()) => Out::Nothing,
            Err(why) => Out::Stop(why),
        }
    }),
    // It finds no functions on any stack and writes nothing (observed).
    (0x2CD, "RtlCaptureStackBackTrace", |_, _| 0.into()),
    (0x1A5, "__C_specific_handler", |k, a| {
        let scopes = Scopes::new(k, a);
        if scopes.leaving { scopes.leave(k) } else { scopes.ask(k) }
    }),
];

fn give_up(code: u32) -> Out {
    Out::Stop(format!("a program found an error it cannot go on from ({code:#x})"))
}

fn name_thread(k: &mut Kernel, id: u32, name: String) {
    let me = k.me().id;
    let id = if id == u32::MAX { me } else { id };
    k.note(format!("thread {id:x} is called {name}"));
}

/// The `__try` parts of a function in C, the inner ones first. Their table is
/// like the one of x64 that Microsoft documents (`SCOPE_TABLE_AMD64`), but with
/// whole addresses, and what a function begins with has its address (observed).
#[derive(Clone, Copy, Default)]
pub(crate) struct Scopes {
    record: u32,
    frame: u32,
    context: u32,
    dispatch: u32,
    /// Where the function is.
    pc: u32,
    table: u32,
    count: u32,
    /// The next one to look at.
    next: u32,
    leaving: bool,
}

xe_state::state!(Scopes { record, frame, context, dispatch, pc, table, count, next, leaving });

struct Scope {
    /// The filter, or what is after `__finally`.
    part: u32,
    /// Where to go on once the error is handled. 0 with `__finally`.
    target: u32,
    start: u32,
    end: u32,
}

impl Scope {
    fn has(&self, pc: u32) -> bool {
        (self.start..self.end).contains(&pc)
    }
}

impl Scopes {
    fn new(k: &mut Kernel, a: &Args) -> Self {
        let [record, frame, context, dispatch] = [a[0], a[1], a[2], a[3]];
        let entry = k.r32(dispatch + dispatch::ENTRY);
        let start = k.r32(entry);
        let table = k.r32(start.wrapping_sub(4));
        let (pc, next, count) = (k.r32(dispatch + dispatch::PC), k.r32(dispatch + dispatch::DONE), k.r32(table));
        let leaving = k.r32(record + record::FLAGS) & flags::UNWINDING != 0;
        Scopes { record, frame, context, dispatch, pc, table, count, next, leaving }
    }

    /// The next one that the function is in.
    fn next(&mut self, k: &mut Kernel) -> Option<Scope> {
        while self.next < self.count && k.fault.is_none() {
            let at = self.table.wrapping_add(4 + 16 * self.next);
            self.next += 1;
            let [start, end, part, target] = [0, 4, 8, 12].map(|o| k.r32(at.wrapping_add(o)));
            let s = Scope { part, target, start, end };
            if s.has(self.pc) {
                return Some(s);
            }
        }
        None
    }

    /// Ask the filters whether they want the error.
    fn ask(mut self, k: &mut Kernel) -> Out {
        let Some(s) = std::iter::from_fn(|| self.next(k)).find(|s| s.target != 0) else { return answer::SEARCH.into() };
        // They get {record, context}. There is room behind what the kernel
        // told this handler.
        let pointers = self.dispatch + dispatch::POINTERS;
        k.words(pointers, &[self.record, self.context]);
        k.call_part(s.part, pointers, self.frame, None, After::Filtered(self, s.target));
        Out::Nothing
    }

    /// A filter has answered. If it wants the error, `target` is where to go on.
    pub(crate) fn filtered(self, k: &mut Kernel, target: u32, wanted: u32) {
        let out = match wanted as i32 {
            0 => self.ask(k),
            ..0 => answer::GO_ON.into(),
            1.. => {
                let code = k.r32(self.record);
                match k.unwind(self.frame, target, self.record, code as u64) {
                    Ok(()) => Out::Nothing,
                    Err(why) => Out::Stop(why),
                }
            }
        };
        finish(k, out);
    }

    /// Do what is after `__finally`, up to where the program goes on.
    fn leave(mut self, k: &mut Kernel) -> Out {
        let is_target = k.r32(self.record + record::FLAGS) & flags::TARGET != 0;
        let target = is_target.then(|| k.r32(self.context + context::PC));
        while let Some(s) = self.next(k) {
            if target.is_some_and(|t| s.has(t) || s.target == t) {
                break;
            }
            if s.target != 0 {
                continue;
            }
            // If this part has an error itself, it is not done again.
            k.w32(self.dispatch + dispatch::DONE, self.next);
            const ABNORMAL: u32 = 1;
            k.call_part(s.part, ABNORMAL, self.frame, Some(self.dispatch), After::Tidied(self));
            return Out::Nothing;
        }
        answer::SEARCH.into()
    }

    /// One such part is done.
    pub(crate) fn tidied(self, k: &mut Kernel) {
        let out = self.leave(k);
        finish(k, out);
    }
}

/// Answer after a call back.
fn finish(k: &mut Kernel, out: Out) {
    match out {
        Out::Value(v) => k.machine.cpu_mut().gpr[3] = v,
        Out::Nothing => {}
        Out::Stop(why) => k.halt_with(why),
    }
}
