//! The end of a title: a game, or the dashboard when a game starts.
//!
//! Programs name functions to call then, each with a priority, and the kernel
//! does its own part in between. The order was observed on a real kernel.

use std::collections::VecDeque;

use crate::after::After;
use crate::calls;
use crate::kernel::{Kernel, Out};
use crate::memory::TITLES;
use crate::objects::Body;

/// Priorities at which the kernel does its own part, before a program's
/// function with the same one. They are signed: 0x81000000 comes last.
const OWN: [(i32, Step); 4] =
    [(0x6E80_0000, Step::LeaveScreen), (0x6D80_0000, Step::EndThreads), (0x6C80_0000, Step::KeepPicture), (-1, Step::FreeMemory)];

#[derive(Default)]
pub(crate) enum Step {
    /// The address of {function, priority, list}.
    Notice(u32),
    LeaveScreen,
    EndThreads,
    KeepPicture,
    #[default]
    FreeMemory,
}

xe_state::state_enum!(Step { Notice(at), LeaveScreen, EndThreads, KeepPicture, FreeMemory });

/// What is left to do.
pub(crate) type Steps = VecDeque<Step>;

impl Kernel {
    /// Name a function to call when the title ends, or do not call it any more.
    pub(crate) fn set_notice(&mut self, at: u32, on: bool) {
        self.notices.retain(|&n| n != at);
        if on {
            self.notices.push(at);
        }
    }

    /// End the title. The call that asks for it returns when that is done.
    pub(crate) fn end_title(&mut self) {
        let mut steps = Vec::from(OWN);
        for at in self.notices.clone() {
            steps.push((self.r32(at + 4) as i32, Step::Notice(at)));
        }
        steps.sort_by_key(|s| std::cmp::Reverse(s.0));
        self.go_through(steps.into_iter().map(|s| s.1).collect());
    }

    pub(crate) fn go_through(&mut self, mut steps: Steps) {
        let Some(step) = steps.pop_front() else { return };
        self.then(After::EndTitle(steps));
        match step {
            Step::LeaveScreen => calls::title_leaves_screen(self),
            Step::EndThreads => end_threads(self),
            Step::KeepPicture => calls::keep_picture(self),
            Step::FreeMemory => free_memory(self),
            // One can take back another.
            Step::Notice(at) if self.notices.contains(&at) => {
                let function = self.r32(at);
                if function != 0 {
                    self.call(function, &[at], After::Nothing);
                }
            }
            Step::Notice(_) => {}
        }
    }

    /// Whether an address is in memory that goes when the title does.
    pub(crate) fn is_titles(&self, ea: u32) -> bool {
        let mut modules = self.modules.iter().filter(|m| !m.system);
        TITLES.iter().any(|a| (a.start..a.end).contains(&ea)) || modules.any(|m| (m.base..m.base + m.size).contains(&ea))
    }
}

/// End the title's threads, and take back its handles and names.
pub(crate) fn end_threads(k: &mut Kernel) {
    if !k.end_title_threads() {
        // Some are where they cannot be stopped, but not for long.
        const MILLISECOND: u64 = 10_000;
        let until = k.now() + MILLISECOND;
        k.then(After::EndThreads);
        if let Out::Value(_) = k.wait(Vec::new(), false, false, Some(until)) {}
        return;
    }
    k.forget_drivers();
    const TITLES: u32 = 0xF8;
    let handles: Vec<u32> = k.handles.keys().copied().filter(|h| h >> 24 == TITLES).collect();
    for h in handles {
        let _ = k.close(h);
    }
    // The names of its drives.
    let names = k.names.iter().filter(|n| n.0.starts_with("\\??\\"));
    let links: Vec<u32> = names.map(|n| *n.1).filter(|at| matches!(k.objects[at].body, Body::Link(_))).collect();
    for at in links {
        k.release_object(at);
    }
}

/// Unload the title's programs and free its memory.
pub(crate) fn free_memory(k: &mut Kernel) {
    let gone = |k: &Kernel, all: Vec<u32>| all.into_iter().filter(|&at| k.is_titles(at)).collect::<Vec<u32>>();
    for at in gone(k, k.timers.keys().copied().collect()) {
        k.timers.remove(&at);
    }
    k.forget_deferred();
    for at in gone(k, k.notices.clone()) {
        k.set_notice(at, false);
    }
    calls::forget_title(k);
    k.unload_title();
    let regions: Vec<u32> = TITLES.iter().flat_map(|a| k.memory.regions.range(a.start..a.end).map(|r| *r.0)).collect();
    for at in regions {
        k.memory.release(at);
    }
    let physical: Vec<u32> = k.memory.physical.iter().filter(|p| !p.1.system).map(|p| *p.0).collect();
    for at in physical {
        k.memory.free_physical(at);
    }
    k.tidy();
}
