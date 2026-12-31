//! What is left to do when a program's function returns that the kernel called,
//! or when a wait is over.
//!
//! These are data and not closures, so that a saved state can have them.

use crate::calls::{self, Reply, Scopes};
use crate::kernel::Kernel;
use crate::title::{self, Steps};
use crate::unwind::{Left, Search};

#[derive(Default)]
pub(crate) enum After {
    #[default]
    Nothing,
    /// The program's call of the kernel returns the same.
    Answer,
    /// Give this back to the pool.
    Free(u32),
    /// Drop a reference to this object, or the last one there was.
    Release(u32),
    ReleaseLast(u32),
    /// Give a program a message from this queue: where its first two words go,
    /// and the others.
    TakeMessage {
        queue: u32,
        first: u32,
        second: u32,
        block: u32,
    },
    /// Go on with the end of the title.
    EndTitle(Steps),
    EndThreads,
    StartDisplay,
    /// The program knows that a picture is over.
    PictureOver,
    /// The program knows about this mode of the display. The record about it is
    /// at `at`, and `call` is the program's function and what it is given.
    ToldOfMode {
        i: usize,
        at: u32,
        call: [u32; 2],
    },
    /// Tell the program with this number about the sound, and those after it.
    TellListeners(usize),
    /// Ask the program with this number for sound, and those after it.
    AskForSound(usize),
    /// A library has set itself up. Its handle is at `out`.
    Attached {
        handle: u32,
        out: u32,
    },
    /// A handler of this thread's is over. Goes on with `then` unless the
    /// program already goes on elsewhere.
    Handled {
        thread: u32,
        id: u64,
        then: Box<After>,
    },
    Searched(Box<Search>),
    Left(Box<Left>),
    /// A filter has said whether it wants the error, and where to go on then.
    Filtered(Scopes, u32),
    /// What is after `__finally` is done.
    Tidied(Scopes),
    /// A driver has been given a request.
    Asked {
        request: u32,
        waits: bool,
        reply: Reply,
    },
    /// The wait for it is over. `answer` is what the driver returned.
    Served {
        request: u32,
        answer: u32,
        reply: Reply,
    },
}

xe_state::state_enum!(After {
    Nothing,
    Answer,
    Free(at),
    Release(at),
    ReleaseLast(at),
    TakeMessage { queue, first, second, block },
    EndTitle(steps),
    EndThreads,
    StartDisplay,
    PictureOver,
    ToldOfMode { i, at, call },
    TellListeners(i),
    AskForSound(i),
    Attached { handle, out },
    Handled { thread, id, then },
    Searched(search),
    Left(left),
    Filtered(scopes, target),
    Tidied(scopes),
    Asked { request, waits, reply },
    Served { request, answer, reply },
});

impl After {
    /// `value` is what the function or the wait returned.
    pub fn go(self, k: &mut Kernel, value: u32) {
        match self {
            After::Nothing => {}
            After::Answer => k.answer(value),
            After::Free(at) => {
                k.free(at);
            }
            After::Release(at) => k.release_object(at),
            After::ReleaseLast(at) => k.release_last(at),
            After::TakeMessage { queue, first, second, block } => {
                calls::take_message(k, queue, [first, second, block], value);
                k.answer(value);
            }
            After::EndTitle(steps) => k.go_through(steps),
            After::EndThreads => title::end_threads(k),
            After::StartDisplay => calls::start_display(k),
            After::PictureOver => calls::picture_over(k),
            After::ToldOfMode { i, at, call } => calls::told_of_mode(k, i, at, call, value),
            After::TellListeners(i) => calls::tell_listeners(k, i),
            After::AskForSound(i) => calls::ask_for_sound(k, i),
            After::Attached { handle, out } => k.attached(handle, out, value),
            After::Handled { thread, id, then } => {
                if k.end_handler(thread, id) {
                    then.go(k, value);
                }
            }
            After::Searched(search) => k.answered(search, value),
            After::Left(left) => k.left(left, value),
            After::Filtered(scopes, target) => scopes.filtered(k, target, value),
            After::Tidied(scopes) => scopes.tidied(k),
            After::Asked { request, waits, reply } => calls::asked(k, request, waits, reply, value),
            After::Served { request, answer, reply } => calls::served(k, request, answer, reply),
        }
    }
}

impl Kernel {
    /// Have the program's call of the kernel return this.
    pub(crate) fn answer(&mut self, result: u32) {
        self.machine.cpu_mut().gpr[3] = result as u64;
    }
}
