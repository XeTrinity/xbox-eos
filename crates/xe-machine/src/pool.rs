//! Host threads for work that takes a few microseconds at a time. They wait
//! actively for a moment before they sleep, since waking a thread takes as
//! long as the work.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering::*};
use std::thread::{JoinHandle, Thread};

const IDLE: u32 = 0;
const WORK: u32 = 1;
const ASLEEP: u32 = 2;
const QUIT: u32 = 3;
const PANICKED: u32 = 4;

/// Turns of the waiting loop, some tens of microseconds.
const PATIENCE: u32 = 2000;

type Task<'a> = &'a (dyn Fn(usize) + Sync);

struct Slot {
    state: AtomicU32,
    /// Address of a [`Task`] that outlives the work.
    task: AtomicUsize,
}

struct Worker {
    slot: Arc<Slot>,
    thread: Thread,
    handle: Option<JoinHandle<()>>,
}

pub struct Pool(Vec<Worker>);

impl Pool {
    pub fn new(threads: usize) -> std::io::Result<Pool> {
        let worker = |n: usize| {
            let slot = Arc::new(Slot { state: AtomicU32::new(IDLE), task: AtomicUsize::new(0) });
            let its = slot.clone();
            let handle = std::thread::Builder::new().name(format!("guest {}", n + 1)).spawn(move || work(&its, n + 1))?;
            Ok(Worker { slot, thread: handle.thread().clone(), handle: Some(handle) })
        };
        (0..threads).map(worker).collect::<std::io::Result<_>>().map(Pool)
    }

    /// How many tasks can run at once.
    pub fn hosts(&self) -> usize {
        self.0.len() + 1
    }

    /// Call `task` with every number below `count` at the same time, 0 on
    /// this thread, and wait for all of them.
    pub fn run(&self, count: usize, task: Task) {
        assert!(count <= self.hosts());
        let workers = &self.0[..count.saturating_sub(1)];
        for w in workers {
            w.slot.task.store(&raw const task as usize, Relaxed);
            if w.slot.state.swap(WORK, AcqRel) == ASLEEP {
                w.thread.unpark();
            }
        }
        // The task must not go away under the others if it panics here.
        let _all = WaitFor(workers);
        if count > 0 {
            task(0);
        }
    }
}

struct WaitFor<'a>(&'a [Worker]);

impl Drop for WaitFor<'_> {
    fn drop(&mut self) {
        for w in self.0 {
            let mut turns = 0u32;
            while w.slot.state.load(Acquire) == WORK {
                turns += 1;
                if turns < PATIENCE { std::hint::spin_loop() } else { std::thread::yield_now() }
            }
            if w.slot.state.load(Acquire) == PANICKED && !std::thread::panicking() {
                panic!("a guest thread's host thread panicked");
            }
        }
    }
}

struct Finish<'a>(&'a Slot);

impl Drop for Finish<'_> {
    fn drop(&mut self) {
        self.0.state.store(if std::thread::panicking() { PANICKED } else { IDLE }, Release);
    }
}

fn work(slot: &Slot, n: usize) {
    let mut turns = 0;
    loop {
        match slot.state.load(Acquire) {
            WORK => {
                let done = Finish(slot);
                // SAFETY: `Pool::run` stays until the state changes.
                let task = unsafe { *(slot.task.load(Relaxed) as *const Task) };
                task(n);
                drop(done);
                turns = 0;
            }
            QUIT => return,
            ASLEEP => std::thread::park(),
            _ if turns < PATIENCE => {
                turns += 1;
                std::hint::spin_loop();
            }
            _ => {
                let _ = slot.state.compare_exchange(IDLE, ASLEEP, AcqRel, Relaxed);
            }
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        for w in &mut self.0 {
            w.slot.state.store(QUIT, Release);
            w.thread.unpark();
            let _ = w.handle.take().unwrap().join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn everyone_works_every_time() {
        let pool = Pool::new(3).unwrap();
        let sums: [AtomicUsize; 4] = Default::default();
        for round in 0..3000 {
            pool.run(1 + round % 4, &|n| {
                sums[n].fetch_add(round, Relaxed);
            });
        }
        let want = |n: usize| (0..3000).filter(|r| r % 4 >= n).sum::<usize>();
        assert_eq!(sums.map(|s| s.into_inner()), [0, 1, 2, 3].map(want));
    }
}
