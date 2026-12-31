//! Threads, locks, events, timers and time. Of locks here is only what
//! [`super::short`] cannot do.

use xe_cpu::state::msr;

use super::Table;
use super::short::section;
use crate::kernel::{Args, Kernel, Out, status};
use crate::objects::{Body, types};
use crate::threads::{Apc, Start, THREAD_SIZE, TLS_SLOTS, Tls, apc, kind, kthread};

/// Offsets in a lock for many readers or one writer. From the Xenia project
/// (`xboxkrnl_threading.h`).
mod shared {
    pub const COUNT: u32 = 0;
    pub const WRITERS_WAIT: u32 = 4;
    pub const READERS_WAIT: u32 = 8;
    pub const READERS: u32 = 0xC;
    pub const WRITER_EVENT: u32 = 0x10;
    pub const READER_SEMAPHORE: u32 = 0x20;
}

const NOBODY: u32 = u32::MAX;

/// Instructions that whoever makes a thread runs before the thread starts.
const HEAD_START: u64 = 500;

pub(super) const TABLE: Table = &[
    (0x0D, "ExCreateThread", create_thread),
    (0x11, "ExInitializeReadWriteLock", |k, a| {
        k.words(a[0], &[NOBODY, 0, 0, 0]);
        k.dispatcher(a[0] + shared::WRITER_EVENT, kind::AUTO_EVENT, 0);
        k.dispatcher(a[0] + shared::READER_SEMAPHORE, kind::SEMAPHORE, 0);
        k.words(a[0] + shared::READER_SEMAPHORE + 0x10, &[i32::MAX as u32, 0]);
        Out::Nothing
    }),
    (0x07, "ExAcquireReadWriteLockExclusive", |k, a| {
        let count = k.r32(a[0]).wrapping_add(1);
        k.w32(a[0], count);
        if count == 0 {
            return status::SUCCESS.into();
        }
        add(k, a[0] + shared::WRITERS_WAIT, 1);
        k.wait(vec![a[0] + shared::WRITER_EVENT], false, false, None)
    }),
    (0x08, "ExAcquireReadWriteLockShared", |k, a| {
        if take_shared(k, a[0]) {
            return status::SUCCESS.into();
        }
        add(k, a[0] + shared::COUNT, 1);
        add(k, a[0] + shared::READERS_WAIT, 1);
        k.wait(vec![a[0] + shared::READER_SEMAPHORE], false, false, None)
    }),
    (0x2DD, "ExTryToAcquireReadWriteLockExclusive", |k, a| {
        let free = k.r32(a[0]) == NOBODY;
        if free {
            k.w32(a[0], 0);
        }
        free.into()
    }),
    (0x2DE, "ExTryToAcquireReadWriteLockShared", |k, a| take_shared(k, a[0]).into()),
    (0x16, "ExReleaseReadWriteLock", release_shared),
    (0x19, "ExTerminateThread", |k, a| {
        k.end_thread(a[0]);
        Out::Nothing
    }),
    (0x5A, "KeDelayExecutionThread", |k, a| {
        let until = k.deadline(a[2]);
        k.wait(Vec::new(), false, a[1] != 0, until.or(Some(0)))
    }),
    (0x6D, "KeInitializeApc", |k, a| {
        k.words(a[0], &[0x0012_0000 | a[5] << 8 & 0xFF00, a[1], 0, 0, a[2], a[3], a[4], a[6], 0, 0]);
        Out::Nothing
    }),
    (0x7A, "KeInsertQueueApc", |k, a| {
        let thread = k.r32(a[0] + 4);
        if k.r8(a[0] + apc::QUEUED) != 0 {
            return false.into();
        }
        k.w8(a[0] + apc::QUEUED, 1);
        let (pc, context) = (k.r32(a[0] + apc::ROUTINE), k.r32(a[0] + apc::CONTEXT));
        k.queue_apc(thread, Apc { at: a[0], pc, args: [context, a[1], a[2]] }).into()
    }),
    (0xE3, "NtQueueApcThread", |k, a| {
        // (handle, function, three arguments)
        let thread = k.object(a[0], Some(k.variable(types::THREAD)));
        thread.map(|at| _ = k.queue_apc(at, Apc { at: 0, pc: a[1], args: [a[2], a[3], a[4]] })).into()
    }),
    (0x1DF, "KiApcNormalRoutineNop", |_, _| 0.into()),
    (0x70, "KeInitializeEvent", |k, a| {
        k.dispatcher(a[0], if a[1] == 0 { kind::EVENT } else { kind::AUTO_EVENT }, a[2]);
        Out::Nothing
    }),
    (0x101, "NtYieldExecution", |k, _| {
        k.make_way();
        status::SUCCESS.into()
    }),
    (0xFC, "NtSuspendThread", |k, a| {
        let thread = k.object(a[0], Some(k.variable(types::THREAD)));
        let suspended = thread.map(|at| {
            let old = k.suspend(at).unwrap_or(0);
            k.w32_opt(a[1], old);
        });
        suspended.into()
    }),
    (0x10A, "ObLookupAnyThreadByThreadId", look_up_thread),
    (0x10B, "ObLookupThreadByThreadId", look_up_thread),
    (0x72, "KeInitializeMutant", |k, a| {
        k.put_mutant(a[0], a[1] != 0);
        Out::Nothing
    }),
    (0x87, "KeReleaseMutant", |k, a| match k.release_mutant(a[0], a[1] as i32) {
        Ok(old) => old.into(),
        Err(_) => Out::Stop("a mutant is released by a thread that does not own it".into()),
    }),
    (0xE2, "NtPulseEvent", |k, a| {
        let event = k.object(a[0], Some(k.variable(types::EVENT)));
        let pulsed = event.map(|at| {
            let old = k.signal(at, 1);
            k.w32(at + 4, 0);
            k.w32_opt(a[1], old);
        });
        pulsed.into()
    }),
    (0x9A, "KeSetCurrentProcessType", |k, a| {
        k.set_process(a[0] == 2);
        Out::Nothing
    }),
    (0x9C, "KeSetDisableBoostThread", |k, a| match k.thread_or_ended(a[0]) {
        Some(t) => std::mem::replace(&mut t.never_boosted, a[1] != 0).into(),
        None => false.into(),
    }),
    // Games switch between several stacks on one thread with these, which they
    // call fibers. What the arguments are is from the Xenia project.
    (0xBB, "MmCreateKernelStack", |k, a| {
        const CALLERS: u32 = 0;
        const SYSTEMS: u32 = 2;
        let system = if a[1] == CALLERS { k.me().system } else { a[1] == SYSTEMS };
        k.stack(system, a[0]).map_or(0, |s| s.0).into()
    }),
    (0xBC, "MmDeleteKernelStack", |k, a| {
        k.free_stack(a[1]);
        Out::Nothing
    }),
    (0x9B, "KeSetCurrentStackPointers", |k, a| {
        k.use_stack(a.long[0], a[2], a[3], a[4]);
        Out::Nothing
    }),
    (0x12A, "RtlGetStackLimits", |k, a| {
        // (out: its lowest address, out: its highest)
        let at = k.current() + kthread::STACK;
        let (top, low) = (k.r32(at), k.r32(at + 4));
        k.w32(a[0], low);
        k.w32(a[1], top);
        Out::Nothing
    }),
    // An interrupt keeps the registers for fractions as they are.
    (0x95, "KeSaveFloatingPointState", |_, _| Out::Nothing),
    (0x90, "KeRestoreFloatingPointState", |_, _| Out::Nothing),
    (0x5D, "KeEnableFpuExceptions", |k, a| {
        const ON: u64 = msr::FE0 | msr::FE1;
        let c = k.machine.cpu_mut();
        c.msr = if a[0] != 0 { c.msr | ON } else { c.msr & !ON };
        Out::Nothing
    }),
    // Parts of the cache can be set aside for a program. There is no cache.
    (0x6B, "KeLockL2", |_, _| status::SUCCESS.into()),
    (0x6C, "KeUnlockL2", |_, _| Out::Nothing),
    (0xCD, "NtCancelTimer", |k, a| {
        let timer = k.object(a[0], Some(k.variable(types::TIMER)));
        let cancelled = timer.map(|at| {
            let set = k.timers.remove(&at).is_some();
            if a[1] != 0 {
                k.w8(a[1], set as u8);
            }
        });
        cancelled.into()
    }),
    (0xFA, "NtSetTimerEx", |k, a| {
        // (handle, time, function to call, mode, its argument, whether that
        // wakes the console, period, out: whether it was set)
        let timer = match k.object(a[0], Some(k.variable(types::TIMER))) {
            Ok(at) => at,
            Err(e) => return e.into(),
        };
        let due = k.r64(a[1]) as i64;
        let call = (a[2] != 0).then_some((k.current(), a[2], a[4]));
        let was_set = k.set_timer(timer, due, a[6], 0, call);
        if a[7] != 0 {
            k.w8(a[7], was_set as u8);
        }
        status::SUCCESS.into()
    }),
    (0x6F, "KeInitializeDpc", |k, a| {
        k.words(a[0], &[0x1300_0000, 0, 0, a[1], a[2], 0, 0]);
        a[0].into()
    }),
    (0x7B, "KeInsertQueueDpc", |k, a| {
        let system = k.me().system;
        k.queue_dpc(a[0], [a[1], a[2]], system).into()
    }),
    (0x8E, "KeRemoveQueueDpc", |k, a| k.unqueue_dpc(a[0]).into()),
    (0x74, "KeInitializeSemaphore", |k, a| {
        k.dispatcher(a[0], kind::SEMAPHORE, a[1]);
        k.w32(a[0] + 0x10, a[2]);
        a[0].into()
    }),
    (0x75, "KeInitializeTimerEx", |k, a| {
        k.dispatcher(a[0], if a[1] == 0 { kind::TIMER } else { kind::AUTO_TIMER }, 0);
        k.words(a[0] + 0x10, &[0; 6]);
        a[0].into()
    }),
    (0x54, "KeCancelTimer", |k, a| k.timers.remove(&a[0]).is_some().into()),
    (0xA6, "KeSetTimer", |k, a| k.set_timer(a[0], a.long[1] as i64, 0, a[2], None).into()),
    (0xA7, "KeSetTimerEx", |k, a| k.set_timer(a[0], a.long[1] as i64, a[2], a[3], None).into()),
    (0x7F, "KePulseEvent", |k, a| {
        let old = k.signal_with(a[0], 1, a[1] as i32);
        k.w32(a[0] + 4, 0);
        old.into()
    }),
    (0x81, "KeQueryBasePriorityThread", |k, a| match k.offset(a[0]) {
        Some(n) => (n as u32).into(),
        None => Out::Stop("not a thread".into()),
    }),
    (0x84, "KeQuerySystemTime", |k, a| {
        let date = k.date();
        k.w64(a[0], date);
        a[0].into()
    }),
    // It has been lowered already, and something was put off until then.
    (0xB3, "KfLowerIrql", |_, _| Out::Nothing),
    (0x88, "KeReleaseSemaphore", |k, a| match k.release_semaphore(a[0], a[2], a[1] as i32) {
        Ok(old) => old.into(),
        Err(_) => Out::Stop("a semaphore went over its limit".into()),
    }),
    (0x8F, "KeResetEvent", |k, a| k.signal(a[0], 0).into()),
    (0x92, "KeResumeThread", |k, a| k.resume(a[0]).unwrap_or(0).into()),
    (0xA9, "KeSuspendThread", |k, a| k.suspend(a[0]).unwrap_or(0).into()),
    (0x97, "KeSetAffinityThread", |k, a| match k.set_affinity(a[0], a[1]) {
        Some(old) => {
            k.w32_opt(a[2], old);
            status::SUCCESS.into()
        }
        None => status::INVALID_PARAMETER.into(),
    }),
    (0x99, "KeSetBasePriorityThread", |k, a| (k.set_offset(a[0], a[1] as i32).unwrap_or(0) as u32).into()),
    (0xA2, "KeSetPriorityClassThread", |k, a| k.set_class(a[0], a[1] != 0).into()),
    (0xA3, "KeSetPriorityThread", |k, a| (k.set_priority(a[0], a[1] as i32).unwrap_or(0) as u32).into()),
    (0x9D, "KeSetEvent", |k, a| k.signal_with(a[0], 1, a[1] as i32).into()),
    (0xAF, "KeWaitForMultipleObjects", |k, a| {
        let objects = (0..a[0]).map(|i| k.r32(a[1] + 4 * i)).collect();
        let until = k.deadline(a[6]);
        k.wait(objects, a[2] == 0, a[5] != 0, until)
    }),
    (0xB0, "KeWaitForSingleObject", |k, a| {
        let until = k.deadline(a[4]);
        k.wait(vec![a[0]], false, a[3] != 0, until)
    }),
    (0x152, "KeTlsAlloc", |k, _| {
        let free = (0..TLS_SLOTS).find(|i| k.devices.tls_used >> i & 1 == 0);
        let Some(i) = free else { return u32::MAX.into() };
        k.devices.tls_used |= 1 << i;
        if !k.me().system {
            k.devices.title_tls |= 1 << i;
        }
        let all: Vec<u32> = k.threads.values().filter_map(|t| t.slot(i)).collect();
        all.into_iter().for_each(|at| k.w32(at, 0));
        i.into()
    }),
    (0x153, "KeTlsFree", |k, a| {
        let used = a[0] < TLS_SLOTS && k.devices.tls_used >> a[0] & 1 != 0;
        if used {
            k.devices.tls_used &= !(1 << a[0]);
            k.devices.title_tls &= !(1 << a[0]);
        }
        used.into()
    }),
    (0x125, "RtlEnterCriticalSection", |k, a| {
        let me = k.current();
        if enter(k, a[0], me) {
            return Out::Nothing;
        }
        add(k, a[0] + section::COUNT, 1);
        // Whoever leaves hands it over; see below.
        k.wait(vec![a[0]], false, false, None)
    }),
    (0x130, "RtlLeaveCriticalSection", |k, a| {
        let depth = add(k, a[0] + section::DEPTH, -1);
        let count = add(k, a[0] + section::COUNT, -1);
        if depth != 0 {
            return Out::Nothing;
        }
        k.w32(a[0] + section::OWNER, 0);
        if count as i32 >= 0
            && let Some(next) = k.next_waiter(a[0])
        {
            k.words(a[0] + section::DEPTH, &[1, next]);
            k.signal(a[0], 1);
        }
        Out::Nothing
    }),
    (0x12E, "RtlInitializeCriticalSection", |k, a| {
        new_section(k, a[0], 0);
        Out::Nothing
    }),
    (0x12F, "RtlInitializeCriticalSectionAndSpinCount", |k, a| {
        new_section(k, a[0], a[1]);
        status::SUCCESS.into()
    }),
];

pub(crate) fn new_section(k: &mut Kernel, at: u32, spins: u32) {
    k.dispatcher(at, kind::AUTO_EVENT, 0);
    k.w8(at + section::SPINS, spins.div_ceil(256).min(255) as u8);
    k.words(at + section::COUNT, &[NOBODY, 0, 0]);
}

fn look_up_thread(k: &mut Kernel, a: &Args) -> Out {
    let Some(at) = k.threads.values().find(|t| t.id == a[0]).map(|t| t.at) else { return status::INVALID_PARAMETER.into() };
    k.reference(at);
    k.w32(a[1], at);
    status::SUCCESS.into()
}

/// Change a counter, and return what it is then.
fn add(k: &mut Kernel, at: u32, n: i32) -> u32 {
    let v = k.r32(at).wrapping_add_signed(n);
    k.w32(at, v);
    v
}

fn enter(k: &mut Kernel, at: u32, me: u32) -> bool {
    let free = k.r32(at + section::COUNT) == NOBODY;
    if !free && k.r32(at + section::OWNER) != me {
        return false;
    }
    add(k, at + section::COUNT, 1);
    add(k, at + section::DEPTH, 1);
    k.w32(at + section::OWNER, me);
    true
}

fn take_shared(k: &mut Kernel, at: u32) -> bool {
    let free = k.r32(at + shared::COUNT) == NOBODY;
    let readers = k.r32(at + shared::READERS);
    if !free && (readers == 0 || k.r32(at + shared::WRITERS_WAIT) != 0) {
        return false;
    }
    add(k, at + shared::COUNT, 1);
    k.w32(at + shared::READERS, readers + 1);
    true
}

fn release_shared(k: &mut Kernel, a: &Args) -> Out {
    let at = a[0];
    if (add(k, at + shared::COUNT, -1) as i32) < 0 {
        k.w32(at + shared::READERS, 0);
        return status::SUCCESS.into();
    }
    if k.r32(at + shared::READERS) == 0 {
        let waiting = k.r32(at + shared::READERS_WAIT);
        if waiting != 0 {
            k.words(at + shared::READERS_WAIT, &[0, waiting]);
            let _ = k.release_semaphore(at + shared::READER_SEMAPHORE, waiting, 1);
            return status::SUCCESS.into();
        }
    } else if add(k, at + shared::READERS, -1) != 0 {
        return status::SUCCESS.into();
    }
    add(k, at + shared::WRITERS_WAIT, -1);
    k.signal(at + shared::WRITER_EVENT, 1);
    status::SUCCESS.into()
}

fn create_thread(k: &mut Kernel, a: &Args) -> Out {
    const SUSPENDED: u32 = 1;
    const SYSTEM: u32 = 2;
    // The caller gets the object's address and not a handle (observed).
    const GIVE_OBJECT: u32 = 0x80;
    let [out, stack, id, startup, start, context, flags] = std::array::from_fn(|i| a[i]);
    let cpu = match flags >> 24 & 0x3F {
        0 => k.here(),
        mask => mask.trailing_zeros() as usize,
    };
    let system = flags & SYSTEM != 0;
    let kind = k.variable(types::THREAD);
    let Some(at) = k.create_object(kind, THREAD_SIZE, Body::Plain) else { return status::NO_MEMORY.into() };
    let tls = if system { Tls::default() } else { k.title_tls() };
    let (pc, args) = if startup != 0 { (startup, [start, context]) } else { (start, [context, 0]) };
    let stack = match stack {
        0 if system => 0x1_0000,
        0 => k.title_stack(),
        size => size,
    };
    let s = Start { system, suspended: flags & SUSPENDED != 0, stack, pc, args, cpu, tls };
    if !k.start_thread(at, s) {
        k.release_object(at);
        return status::NO_MEMORY.into();
    }
    let result = if flags & GIVE_OBJECT != 0 {
        k.reference(at);
        at
    } else {
        k.add_handle(at)
    };
    k.w32(out, result);
    let number = k.r32(at + kthread::ID);
    k.w32_opt(id, number);
    // It takes a console a while to start the thread on another processor.
    // Programs keep the handle meanwhile, and the thread may count on that
    // (Groove Music's do: they come to it 33 ticks after this returns or later).
    k.machine.go_ahead(HEAD_START);
    status::SUCCESS.into()
}
