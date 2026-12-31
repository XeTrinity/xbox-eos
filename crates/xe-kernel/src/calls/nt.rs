//! Calls that take handles: events, timers and the like.

use super::Table;
use crate::kernel::{Kernel, status};
use crate::objects::{Body, types};
use crate::threads::kind;

const FILE_SIZE: u32 = 0x60;
/// Sizes of the objects behind the handles made here.
const DIRECTORY_SIZE: u32 = 0x40;
const EVENT_SIZE: u32 = 0x10;
const MUTANT_SIZE: u32 = 0x20;
const SEMAPHORE_SIZE: u32 = 0x14;
const TIMER_SIZE: u32 = 0x28;

pub(super) const TABLE: Table = &[
    (0xCF, "NtClose", |k, a| k.close(a[0]).into()),
    (0xD1, "NtCreateEvent", |k, a| {
        let (auto, set) = (a[2] != 0, a[3] != 0);
        k.new_handle(a[0], a[1], types::EVENT, EVENT_SIZE, |k, at| {
            k.dispatcher(at, if auto { kind::AUTO_EVENT } else { kind::EVENT }, set as u32);
        })
        .into()
    }),
    // Names need no directory here, so it is only something to close.
    (0xD0, "NtCreateDirectoryObject", |k, a| k.new_handle(a[0], a[1], types::DIRECTORY, DIRECTORY_SIZE, |_, _| ()).into()),
    (0xD4, "NtCreateMutant", |k, a| {
        let owned = a[2] != 0;
        k.new_handle(a[0], a[1], types::MUTANT, MUTANT_SIZE, |k, at| k.put_mutant(at, owned)).into()
    }),
    (0xD5, "NtCreateSemaphore", |k, a| {
        let (count, most) = (a[2], a[3]);
        k.new_handle(a[0], a[1], types::SEMAPHORE, SEMAPHORE_SIZE, |k, at| {
            k.dispatcher(at, kind::SEMAPHORE, count);
            k.w32(at + 0x10, most);
        })
        .into()
    }),
    (0xD7, "NtCreateTimer", |k, a| {
        let auto = a[2] != 0;
        k.new_handle(a[0], a[1], types::TIMER, TIMER_SIZE, |k, at| {
            k.dispatcher(at, if auto { kind::AUTO_TIMER } else { kind::TIMER }, 0);
        })
        .into()
    }),
    (0xCE, "NtClearEvent", |k, a| {
        let event = k.object(a[0], Some(k.variable(types::EVENT)));
        event.map(|at| k.w32(at + 4, 0)).into()
    }),
    (0xF6, "NtSetEvent", |k, a| {
        let event = k.object(a[0], Some(k.variable(types::EVENT)));
        let set = event.map(|at| {
            let old = k.signal(at, 1);
            k.w32_opt(a[1], old);
        });
        set.into()
    }),
    (0xF2, "NtReleaseMutant", |k, a| {
        let released = k.object(a[0], Some(k.variable(types::MUTANT))).and_then(|at| k.release_mutant(at, 1));
        released.map(|old| k.w32_opt(a[1], old)).into()
    }),
    (0xF3, "NtReleaseSemaphore", |k, a| {
        let released = k.object(a[0], Some(k.variable(types::SEMAPHORE))).and_then(|at| k.release_semaphore(at, a[1], 1));
        released.map(|old| k.w32_opt(a[2], old)).into()
    }),
    (0xF5, "NtResumeThread", |k, a| {
        let thread = k.object(a[0], Some(k.variable(types::THREAD)));
        let resumed = thread.map(|at| {
            let old = k.resume(at).unwrap_or(0);
            k.w32_opt(a[1], old);
        });
        resumed.into()
    }),
    (0xDA, "NtDuplicateObject", |k, a| {
        // (handle, out, options)
        const CLOSE_SOURCE: u32 = 1;
        let copied = k.object(a[0], None).map(|at| {
            let handle = k.add_handle(at);
            k.w32_opt(a[1], handle);
        });
        if a[2] & CLOSE_SOURCE != 0 {
            let _ = k.close(a[0]);
        }
        copied.into()
    }),
    (0xFD, "NtWaitForSingleObjectEx", |k, a| {
        // (handle, mode, alertable, timeout)
        match k.object(a[0], None) {
            Ok(at) => {
                let (object, until) = (k.waitable(at), k.deadline(a[3]));
                k.wait(vec![object], false, a[2] != 0, until)
            }
            Err(e) => e.into(),
        }
    }),
    (0xFB, "NtSignalAndWaitForSingleObjectEx", |k, a| {
        // (handle to signal, handle to wait for, mode, alertable, timeout)
        let objects = k.object(a[0], None).and_then(|first| Ok((first, k.object(a[1], None)?)));
        match objects.and_then(|(first, at)| set_off(k, first).map(|_| at)) {
            Ok(at) => {
                let (object, until) = (k.waitable(at), k.deadline(a[4]));
                k.wait(vec![object], false, a[3] != 0, until)
            }
            Err(e) => e.into(),
        }
    }),
    (0xFE, "NtWaitForMultipleObjectsEx", |k, a| {
        // (count, handles, type, mode, alertable, timeout)
        let mut objects = Vec::new();
        for i in 0..a[0] {
            let handle = k.r32(a[1] + 4 * i);
            match k.object(handle, None) {
                Ok(at) => objects.push(k.waitable(at)),
                Err(e) => return e.into(),
            }
        }
        let until = k.deadline(a[5]);
        k.wait(objects, a[2] == 0, a[4] != 0, until)
    }),
    // (out, access, name, status block, sharing, options)
    (0xE6, "NtQueryEvent", |k, a| {
        // {whether it goes off by itself, whether it is set}
        let event = k.object(a[0], Some(k.variable(types::EVENT)));
        let known = event.map(|at| {
            let words = [(k.r8(at) == kind::AUTO_EVENT) as u32, k.r32(at + 4)];
            k.words(a[1], &words);
        });
        known.into()
    }),
    (0xEA, "NtQueryMutant", |k, a| {
        // {state, whether the caller has it, whether its owner ended: u8 each}
        let mutant = k.object(a[0], Some(k.variable(types::MUTANT)));
        let known = mutant.map(|at| {
            let (state, own) = (k.r32(at + 4), k.r32(at + 0x18) == k.current());
            k.w32(a[1], state);
            k.write(a[1] + 4, &[own as u8, 0]);
        });
        known.into()
    }),
    (0xEB, "NtQuerySemaphore", |k, a| {
        // {count, the most}
        let semaphore = k.object(a[0], Some(k.variable(types::SEMAPHORE)));
        let known = semaphore.map(|at| {
            let words = [k.r32(at + 4), k.r32(at + 0x10)];
            k.words(a[1], &words);
        });
        known.into()
    }),
    (0xED, "NtQueryTimer", |k, a| {
        // {time until it is due: i64, whether it is set off: u8}. The time goes
        // on below 0, also for a timer that nobody has started.
        let timer = k.object(a[0], Some(k.variable(types::TIMER)));
        let known = timer.map(|at| {
            let (due, set) = (k.r64(at + 0x10), k.r32(at + 4) != 0);
            k.w64(a[1], due.wrapping_sub(k.now()));
            k.w8(a[1] + 8, set as u8);
        });
        known.into()
    }),
    (0xF9, "NtSetSystemTime", |k, a| {
        // (date, out: what it was)
        let (new, old) = (k.r64(a[0]), k.date());
        k.epoch = new.wrapping_sub(k.now());
        k.show_time();
        if a[1] != 0 {
            k.w64(a[1], old);
        }
        status::SUCCESS.into()
    }),
    (0xE0, "NtOpenSymbolicLinkObject", |k, a| {
        let Some((name, _)) = k.attributes(a[1]) else { return status::INVALID_PARAMETER.into() };
        let link = k.names.get(&name.to_lowercase()).copied().filter(|at| matches!(k.objects[at].body, Body::Link(_)));
        let Some(at) = link else { return status::OBJECT_NAME_NOT_FOUND.into() };
        let handle = k.add_handle(at);
        k.w32(a[0], handle);
        status::SUCCESS.into()
    }),
    (0xEC, "NtQuerySymbolicLinkObject", |k, a| {
        let target = match k.object(a[0], None).map(|at| &k.objects[&at].body) {
            Ok(Body::Link(target)) => target.clone().into_bytes(),
            Ok(_) => return status::OBJECT_TYPE_MISMATCH.into(),
            Err(e) => return e.into(),
        };
        let (room, buffer) = (k.r16(a[1] + 2) as usize, k.r32(a[1] + 4));
        let n = target.len().min(room);
        k.write(buffer, &target[..n]);
        k.w16(a[1], n as u16);
        k.w32_opt(a[2], target.len() as u32);
        status::SUCCESS.into()
    }),
];

/// Do to an object what lets a thread go on that waits for it.
fn set_off(k: &mut Kernel, at: u32) -> Result<(), u32> {
    match k.r8(at) {
        kind::EVENT | kind::AUTO_EVENT => Ok(k.signal(at, 1)),
        kind::MUTANT => k.release_mutant(at, 1),
        kind::SEMAPHORE => k.release_semaphore(at, 1, 1),
        _ => Err(status::OBJECT_TYPE_MISMATCH),
    }
    .map(|_| ())
}
