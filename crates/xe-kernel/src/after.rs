//! What is left to do when a program's function returns that the kernel called,
//! or when a wait is over.
//!
//! These are data and not closures, so that a saved state can have them.

use crate::calls::Scopes;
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
    /// Go on with the end of the title.
    EndTitle(Steps),
    EndThreads,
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
}

xe_state::state_enum!(After {
    Nothing,
    Answer,
    Free(at),
    Release(at),
    ReleaseLast(at),
    EndTitle(steps),
    EndThreads,
    Attached { handle, out },
    Handled { thread, id, then },
    Searched(search),
    Left(left),
    Filtered(scopes, target),
    Tidied(scopes),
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
            After::EndTitle(steps) => k.go_through(steps),
            After::EndThreads => title::end_threads(k),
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
        }
    }
}

impl Kernel {
    /// Have the program's call of the kernel return this.
    pub(crate) fn answer(&mut self, result: u32) {
        self.machine.cpu_mut().gpr[3] = result as u64;
    }
}
