//! Calls that take handles: files, events and the like.

use super::Table;
use super::drivers::{self, Want};
use super::volumes::ask_part;
use crate::after::After;
use crate::files::{DEVICE_AUTH, DISC_DRIVE, Data, ENTRY_SIZE, FLASH, How, fits, part_of};
use crate::guest::latin;
use crate::kernel::{Args, Kernel, Out, status};
use crate::objects::{Body, FILE_EVENT, types};
use crate::storage::name_bytes;
use crate::threads::{Apc, kind};

/// Kinds of information about a volume and about a file. The Xenia project
/// lists them (`info/file.h`, `info/volume.h`).
mod information {
    pub const VOLUME: u32 = 1;
    pub const SIZE: u32 = 3;
    pub const DEVICE: u32 = 4;
    pub const KIND: u32 = 5;
    pub const BASIC: u32 = 4;
    pub const INTERNAL: u32 = 6;
    pub const RENAME: u32 = 10;
    pub const DISPOSITION: u32 = 13;
    pub const POSITION: u32 = 14;
    pub const ALIGNMENT: u32 = 17;
    pub const ALLOCATION: u32 = 19;
    pub const END: u32 = 20;
    /// Not in that list: files of a USB drive that become devices (observed).
    pub const JOIN: u32 = 24;
    pub const SECTOR: u32 = 26;
    pub const PACKED: u32 = 27;
    pub const COMPLETION: u32 = 30;
    pub const NETWORK_OPEN: u32 = 34;
}

/// Size of a file's object.
const FILE_SIZE: u32 = 0x60;
/// Sizes of the objects behind the handles made here.
const DIRECTORY_SIZE: u32 = 0x40;
const EVENT_SIZE: u32 = 0x10;
const MUTANT_SIZE: u32 = 0x20;
const SEMAPHORE_SIZE: u32 = 0x14;
const TIMER_SIZE: u32 = 0x28;
/// Read from where the last read ended.
const FROM_POSITION: u64 = 0xFFFF_FFFF_FFFF_FFFE;
/// Write behind what is there.
const AT_END: u64 = 0xFFFF_FFFF_FFFF_FFFF;
/// Size of the parts that some reads and writes are split into.
const PAGE: usize = 0x1000;
/// Have the hard drive do something itself (observed).
const ATA_COMMAND: u32 = 0x4_D028;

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
    (0xDF, "NtOpenFile", |k, a| open(k, a[0], a[2], a[3], Want { access: a[1], share: a[4], how: How::open(a[5]) })),
    // (out, access, name, status block, size to reserve, attributes, sharing,
    // disposition, options)
    (0xD2, "NtCreateFile", |k, a| {
        let how = How { disposition: a[7], options: k.stack_arg(8), attributes: a[5] };
        open(k, a[0], a[2], a[3], Want { access: a[1], share: a[6], how })
    }),
    (0xE7, "NtQueryFullAttributesFile", |k, a| {
        let Some((path, _)) = k.attributes(a[0]) else { return status::INVALID_PARAMETER.into() };
        if let Some((on, rest)) = k.driven_path(&path) {
            return drivers::attributes(k, on, &path, &rest, a[1]);
        }
        let found = k.open(&path).map(|f| {
            k.leave(&f.data);
            k.put_file_info(a[1], &f.about);
        });
        found.inspect_err(|e| k.note(format!("{path} was not found: {e:#x}"))).into()
    }),
    (0xE8, "NtQueryInformationFile", |k, a| {
        // (handle, status block, out, size, class)
        if let Some(at) = k.driven(a[0]) {
            match a[4] {
                information::ALIGNMENT => {}
                information::POSITION => {
                    let position = drivers::position(k, at);
                    k.w64(a[2], position);
                    k.words(a[1], &[status::SUCCESS, 8]);
                    return status::SUCCESS.into();
                }
                _ => return drivers::information(k, a, at, false),
            }
        }
        let (about, at, data) = match k.file(a[0]) {
            Ok((_, f)) => (f.about, f.at, f.data.clone()),
            Err(e) => return e.into(),
        };
        let about = k.about(&data, about);
        let sector = if let Data::Disc(_, block) = data { block } else { 0 };
        let written = match a[4] {
            information::INTERNAL => {
                k.w64(a[2], a[0] as u64);
                8
            }
            information::POSITION => {
                k.w64(a[2], at);
                8
            }
            // Where it is on its device, so that a program can read files in
            // the order that is fastest.
            information::SECTOR => {
                k.w32(a[2], sector);
                4
            }
            // Whether it was packed when the disc was made. Such a file begins
            // with this mark (from the Xenia project).
            information::PACKED => {
                const MARK: [u8; 4] = [0x0F, 0xF5, 0x12, 0xED];
                let packed = k.read_file(&data, &about, 0, 4).is_ok_and(|start| start == MARK);
                k.w32(a[2], packed as u32);
                4
            }
            // Bits that are zero in the address of a buffer that its device can
            // read into. Observed for a file on the hard drive.
            information::ALIGNMENT => {
                k.w32(a[2], 1);
                4
            }
            information::NETWORK_OPEN => {
                k.put_file_info(a[2], &about);
                0x38
            }
            n => return Out::Stop(format!("information {n} about a file is not written yet")),
        };
        k.words(a[1], &[status::SUCCESS, written]);
        status::SUCCESS.into()
    }),
    (0xF7, "NtSetInformationFile", |k, a| {
        // (handle, status block, data, its size, class)
        if let Some(at) = k.driven(a[0]) {
            match a[4] {
                information::COMPLETION => {}
                information::POSITION => {
                    let to = k.r64(a[2]);
                    drivers::set_position(k, at, to);
                    k.words(a[1], &[status::SUCCESS, 0]);
                    return status::SUCCESS.into();
                }
                information::RENAME => return Out::Stop("a program's driver cannot be asked for that yet".into()),
                _ => return drivers::information(k, a, at, true),
            }
        }
        let (data, about) = match k.file(a[0]) {
            Ok((_, f)) => (f.data.clone(), f.about),
            Err(e) => return e.into(),
        };
        let set = match a[4] {
            information::BASIC => {
                // When it was made, read, written and changed, and attributes.
                // Zeros stay as they are.
                let [made, read, written] = [0, 8, 16].map(|i| Some(k.r64(a[2] + i)).filter(|&d| d != 0 && d != u64::MAX));
                let attributes = Some(k.r32(a[2] + 0x20)).filter(|&v| v != 0);
                k.change(&data, attributes, [made, written, read])
            }
            information::RENAME => {
                // {whether to replace what is there, root, counted name}
                let (replace, root) = (k.r8(a[2]) != 0, k.r32(a[2] + 4));
                let path = k.rooted(root, a[2] + 8);
                rename(k, a[0], &data, &path, replace)
            }
            information::DISPOSITION => {
                let doomed = k.r8(a[2]) != 0;
                k.doom(&data, doomed)
            }
            // Room is only taken when something is written there, so this can
            // only make a file shorter.
            information::ALLOCATION => match k.r64(a[2]) {
                size if size < k.about(&data, about).size => k.resize(&data, size),
                _ => Ok(()),
            },
            information::END => {
                let size = k.r64(a[2]);
                k.resize(&data, size)
            }
            information::JOIN => k.join_files(a[2], a[3]),
            information::POSITION => {
                let to = k.r64(a[2]);
                k.file(a[0]).map(|(_, f)| f.at = to)
            }
            information::COMPLETION => {
                // {queue that hears when a read is done, what to tell it}
                let (queue, key) = (k.r32(a[2]), k.r32(a[2] + 4));
                let queue = k.object(queue, Some(k.variable(types::COMPLETION)));
                queue.and_then(|queue| {
                    k.file(a[0])?.1.port = Some((queue, key));
                    k.reference(queue);
                    Ok(())
                })
            }
            n => return Out::Stop(format!("setting information {n} of a file is not written yet")),
        };
        k.words(a[1], &[set.err().unwrap_or(status::SUCCESS), 0]);
        set.into()
    }),
    (0xD9, "NtDeviceIoControlFile", |k, a| {
        // (handle, event, call when done, its context, status block, what to
        // do, data, its size, out, its size)
        const NEXT_ACCESSORY: u32 = 0x47_4000;
        let path = match k.file(a[0]) {
            Ok((_, f)) => f.path.clone(),
            Err(e) => return e.into(),
        };
        // No accessory ever asks for this.
        if path == DEVICE_AUTH && a[5] == NEXT_ACCESSORY {
            return status::PENDING.into();
        }
        let (out, room) = (k.stack_arg(8), k.stack_arg(9));
        if let Some((part, _)) = part_of(&path) {
            if a[5] == ATA_COMMAND {
                return ask_hard_drive(k, a[6], a[4]).into();
            }
            let Some(answer) = ask_part(k, part, a[5]) else { return Out::Stop("the drive cannot do that yet".into()) };
            let answered = answer.and_then(|b| if b.len() > room as usize { Err(status::BUFFER_TOO_SMALL) } else { Ok(b) });
            // What did not work is only in the result (observed).
            return answered
                .map(|b| {
                    k.words(a[4], &[status::SUCCESS, b.len() as u32]);
                    k.write(out, &b);
                })
                .into();
        }
        if !path.starts_with(DISC_DRIVE) {
            return Out::Stop("this device cannot do that yet".into());
        }
        match super::hardware::ask_drive(k, a[5]) {
            Some(result) => {
                let answer = result.clone().unwrap_or_default();
                let part = &answer[..answer.len().min(room as usize)];
                k.write(out, part);
                let result = result.err().unwrap_or(status::SUCCESS);
                k.words(a[4], &[result, part.len() as u32]);
                result.into()
            }
            None => Out::Stop("the disc drive cannot do that yet".into()),
        }
    }),
    (0xF0, "NtReadFile", |k, a| match k.driven(a[0]) {
        Some(at) => drivers::transfer(k, a, at, false),
        None => read(k, a, |k, data| k.write(a[5], data)),
    }),
    (0xF1, "NtReadFileScatter", |k, a| {
        // The same, but in place of a buffer there are the addresses of pages.
        if k.driven(a[0]).is_some() {
            return Out::Stop("a program's driver cannot be asked for that yet".into());
        }
        read(k, a, |k, data| {
            for (i, part) in (0..).zip(data.chunks(PAGE)) {
                let page = k.r32(a[5] + 4 * i);
                k.write(page, part);
            }
        })
    }),
    (0xFF, "NtWriteFile", |k, a| {
        if let Some(at) = k.driven(a[0]) {
            return drivers::transfer(k, a, at, true);
        }
        let data = k.bytes(a[5], a[6] as usize);
        write(k, a, &data)
    }),
    (0x100, "NtWriteFileGather", |k, a| {
        if k.driven(a[0]).is_some() {
            return Out::Stop("a program's driver cannot be asked for that yet".into());
        }
        let pages = (0..a[6]).step_by(PAGE).zip(0..);
        let parts: Vec<(u32, u32)> = pages.map(|(done, i)| (k.r32(a[5] + 4 * i), a[6] - done)).collect();
        let data: Vec<u8> = parts.into_iter().flat_map(|(page, left)| k.bytes(page, PAGE.min(left as usize))).collect();
        write(k, a, &data)
    }),
    // Every read and write is over when its call returns.
    (0x2B8, "NtCancelIoFile", |k, a| {
        if let Err(e) = k.file(a[0]) {
            return e.into();
        }
        k.words(a[1], &[status::SUCCESS, 0]);
        status::SUCCESS.into()
    }),
    (0x2B9, "NtCancelIoFileEx", |k, a| match k.file(a[0]) {
        Ok(_) => status::NOT_FOUND.into(),
        Err(e) => e.into(),
    }),
    (0xDB, "NtFlushBuffersFile", |k, a| {
        if let Some(at) = k.driven(a[0]) {
            return drivers::flush(k, at, a[1]);
        }
        let flushed = k.file(a[0]).map(|(_, f)| f.data.clone()).and_then(|data| k.flush(&data));
        k.words(a[1], &[flushed.err().unwrap_or(status::SUCCESS), 0]);
        flushed.into()
    }),
    (0xD8, "NtDeleteFile", |k, a| {
        let Some((path, _)) = k.attributes(a[0]) else { return status::INVALID_PARAMETER.into() };
        if let Some((on, rest)) = k.driven_path(&path) {
            return drivers::delete(k, on, &path, &rest);
        }
        let deleted = k.open(&path).and_then(|f| {
            let doomed = k.doom(&f.data, true);
            k.leave(&f.data);
            doomed
        });
        deleted.into()
    }),
    (0xE4, "NtQueryDirectoryFile", list),
    (0xEF, "NtQueryVolumeInformationFile", |k, a| {
        // (handle, status block, out, room, class)
        if let Some(at) = k.driven(a[0]) {
            if a[4] != information::DEVICE {
                return drivers::volume(k, a, at);
            }
            let kind = drivers::device_kind(k, at);
            k.words(a[2], &[kind, 0]);
            k.words(a[1], &[status::SUCCESS, 8]);
            return status::SUCCESS.into();
        }
        let path = match k.file(a[0]) {
            Ok((_, f)) => f.path.clone(),
            Err(e) => return e.into(),
        };
        if a[4] == information::DEVICE {
            // {kind, features}. The first two have the numbers of Windows, and
            // all but that of a drive were observed. A drive does not have to
            // be formatted for this.
            const DISC: [u32; 2] = [2, 0];
            const DRIVE: [u32; 2] = [7, 0];
            const MEMORY: [u32; 2] = [0x3C, 0];
            const PACKAGE: [u32; 2] = [0x3D, 4];
            const INSTALLED: [u32; 2] = [0x40, 0];
            let kind = if path.starts_with(DISC_DRIVE) {
                DISC
            } else if path.starts_with(FLASH) {
                MEMORY
            } else if k.packaged(&path).is_some() {
                PACKAGE
            } else if k.on_installed(&path).is_some() {
                INSTALLED
            } else {
                DRIVE
            };
            k.words(a[2], &kind);
            k.words(a[1], &[status::SUCCESS, 8]);
            return status::SUCCESS.into();
        }
        let room = match k.room(&path) {
            Ok(room) => room,
            Err(e) => return e.into(),
        };
        let written = match a[4] {
            information::VOLUME => {
                let date = k.epoch;
                k.w64(a[2], date);
                k.words(a[2] + 8, &[0, 0, 0]);
                0x14
            }
            information::SIZE => {
                k.w64(a[2], room.units);
                k.w64(a[2] + 8, room.free);
                k.words(a[2] + 16, &[room.unit, room.sector]);
                0x18
            }
            information::KIND => {
                // {attributes, longest name, size of the name, name}
                k.words(a[2], &[0, room.longest, room.kind.len() as u32]);
                k.write(a[2] + 12, room.kind.as_bytes());
                12 + room.kind.len() as u32
            }
            n => return Out::Stop(format!("information {n} about a volume is not written yet")),
        };
        k.words(a[1], &[status::SUCCESS, written]);
        status::SUCCESS.into()
    }),
    (0xD3, "NtCreateIoCompletion", |k, a| {
        let made = k.new_handle(a[0], a[2], types::COMPLETION, SEMAPHORE_SIZE, |k, at| {
            k.dispatcher(at, kind::SEMAPHORE, 0);
            k.w32(at + 0x10, i32::MAX as u32);
            k.objects.get_mut(&at).unwrap().body = Body::Completion(Default::default());
        });
        made.into()
    }),
    (0xF8, "NtSetIoCompletion", |k, a| {
        // (handle, two words for the receiver, status, size)
        let queue = match k.object(a[0], Some(k.variable(types::COMPLETION))) {
            Ok(at) => at,
            Err(e) => return e.into(),
        };
        complete(k, queue, [a[1], a[2], a[3], a[4]]).map(|_| ()).into()
    }),
    (0xF4, "NtRemoveIoCompletion", |k, a| {
        // (handle, out: the first word, out: the second, status block, timeout)
        let queue = match k.object(a[0], Some(k.variable(types::COMPLETION))) {
            Ok(at) => at,
            Err(e) => return e.into(),
        };
        let until = k.deadline(a[4]);
        k.wait_then(queue, false, until, After::TakeMessage { queue, first: a[1], second: a[2], block: a[3] })
    }),
    // What an object is like now: (handle, out). All of these were observed.
    (0xE9, "NtQueryIoCompletion", |k, a| {
        let queue = k.object(a[0], Some(k.variable(types::COMPLETION)));
        let waiting = queue.map(|at| match &k.objects[&at].body {
            Body::Completion(messages) => messages.len() as u32,
            _ => 0,
        });
        waiting.map(|n| k.w32(a[1], n)).into()
    }),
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

/// The wait for a queue is over: write the message to these three places.
pub(crate) fn take_message(k: &mut Kernel, queue: u32, [first, second, block]: [u32; 3], result: u32) {
    if result == status::SUCCESS
        && let Some(Body::Completion(messages)) = k.objects.get_mut(&queue).map(|o| &mut o.body)
        && let Some([x, y, status, size]) = messages.pop_front()
    {
        k.w32(first, x);
        k.w32(second, y);
        k.words(block, &[status, size]);
    }
}

/// Open a file by an attributes record.
fn open(k: &mut Kernel, out: u32, attributes: u32, result: u32, want: Want) -> Out {
    let Some((path, _)) = k.attributes(attributes) else { return status::INVALID_PARAMETER.into() };
    if let Some((on, rest)) = k.driven_path(&path) {
        return drivers::open(k, on, &path, &rest, want, out, result);
    }
    let found = if k.refuses(&path, want.access, want.how) { Err(status::ACCESS_DENIED) } else { k.open_as(&path, want.how) };
    let opened = found.and_then(|(mut f, outcome)| {
        let kind = k.variable(types::FILE);
        let device = k.packaged(&f.path).or(k.on_installed(&f.path)).map(|(device, _)| device);
        f.device = device;
        let at = k.create_object(kind, FILE_SIZE, Body::File(f)).ok_or(status::NO_MEMORY)?;
        device.into_iter().for_each(|device| k.reference(device));
        Ok((at, outcome))
    });
    match opened {
        Ok((at, outcome)) => {
            k.note(format!("open {path}"));
            k.dispatcher(at + FILE_EVENT, kind::EVENT, 0);
            let handle = k.add_handle(at);
            k.release_object(at);
            k.w32(out, handle);
            k.words(result, &[status::SUCCESS, outcome]);
            status::SUCCESS.into()
        }
        Err(e) => {
            k.note(format!("{path} was not opened: {e:#x}"));
            k.words(result, &[e, 0]);
            e.into()
        }
    }
}

/// Give the next name in a directory: (handle, event, call when done, its
/// context, status block, buffer, size, pattern, whether to start over).
fn list(k: &mut Kernel, a: &Args) -> Out {
    if let Some(at) = k.driven(a[0]) {
        return drivers::list(k, a, at);
    }
    let pattern = (a[7] != 0).then(|| latin(&k.counted(a[7]))).filter(|p| !p.is_empty());
    let again = k.stack_arg(8) != 0;
    let (path, data, pattern, at) = match k.file(a[0]) {
        Ok((_, f)) if f.is_directory() => {
            // The first call says what it is about.
            if f.pattern.is_none() {
                f.pattern = Some(pattern.unwrap_or("*".into()));
            }
            if again {
                f.at = 0;
            }
            (f.path.clone(), f.data.clone(), f.pattern.clone().unwrap(), f.at)
        }
        Ok(_) => return status::INVALID_PARAMETER.into(),
        Err(e) => return e.into(),
    };
    let entries = match k.list(&path, &data) {
        Ok(entries) => entries,
        Err(e) => return e.into(),
    };
    let pattern = name_bytes(&pattern);
    let next = entries.into_iter().filter(|e| fits(&name_bytes(&e.name), &pattern)).nth(at as usize);
    let (result, size) = match &next {
        Some(e) if ENTRY_SIZE + e.name.chars().count() as u32 <= a[6] => {
            k.put_entry(a[5], e);
            if let Ok((_, f)) = k.file(a[0]) {
                f.at += 1;
            }
            (status::SUCCESS, ENTRY_SIZE + e.name.chars().count() as u32)
        }
        Some(_) => (status::BUFFER_TOO_SMALL, 0),
        None if at == 0 => (status::NO_SUCH_FILE, 0),
        None => (status::NO_MORE_FILES, 0),
    };
    k.words(a[4], &[result, size]);
    result.into()
}

/// (handle, event, call when done, its context, status block, buffer, size,
/// offset). `put` puts what was read where it goes.
fn read(k: &mut Kernel, a: &Args, put: impl FnOnce(&mut Kernel, &[u8])) -> Out {
    let from = if a[7] != 0 { k.r64(a[7]) } else { FROM_POSITION };
    let (at, data, about, position) = match k.file(a[0]) {
        Ok((at, f)) => (at, f.data.clone(), f.about, f.at),
        Err(e) => return e.into(),
    };
    let from = if from == FROM_POSITION { position } else { from };
    let part = match k.read_file(&data, &about, from, a[6] as usize) {
        Ok(part) => part,
        Err(e) => return e.into(),
    };
    if let Ok((_, f)) = k.file(a[0]) {
        f.at = from + part.len() as u64;
    }
    put(k, &part);
    let result = if part.is_empty() && a[6] != 0 { status::END_OF_FILE } else { status::SUCCESS };
    done(k, a, at, result, part.len() as u32, k.current())
}

/// (handle, event, call when done, its context, status block, buffer, size,
/// offset). `data` is what the buffer is about.
fn write(k: &mut Kernel, a: &Args, data: &[u8]) -> Out {
    let to = if a[7] != 0 { k.r64(a[7]) } else { FROM_POSITION };
    let (at, file, about, position) = match k.file(a[0]) {
        Ok((at, f)) => (at, f.data.clone(), f.about, f.at),
        Err(e) => return e.into(),
    };
    let to = match to {
        FROM_POSITION => position,
        AT_END => k.about(&file, about).size,
        to => to,
    };
    if let Err(e) = k.write_file(&file, to, data) {
        return e.into();
    }
    if let Ok((_, f)) = k.file(a[0]) {
        f.at = to + data.len() as u64;
    }
    done(k, a, at, status::SUCCESS, data.len() as u32, k.current())
}

/// Give a file another path. What is there already goes if `replace` says so.
fn rename(k: &mut Kernel, handle: u32, data: &Data, path: &str, replace: bool) -> Result<(), u32> {
    let path = match k.rename(data, path, replace) {
        // In a package that takes two steps.
        Err(status::OBJECT_NAME_COLLISION) if replace => {
            let old = k.open(path)?;
            let doomed = k.doom(&old.data, true);
            k.leave(&old.data);
            doomed?;
            k.rename(data, path, false)?
        }
        result => result?,
    };
    k.file(handle)?.1.path = path;
    Ok(())
}

/// Do a command of the hard drive's own (observed): {8 bytes with the command
/// in the seventh, bytes to move, buffer}.
fn ask_hard_drive(k: &mut Kernel, record: u32, result: u32) -> Result<(), u32> {
    const IDENTIFY: u8 = 0xEC;
    const RECORD: u32 = 0x10;
    let (command, size, buffer) = (k.r8(record + 6), k.r32(record + 8), k.r32(record + 0xC));
    if command != IDENTIFY {
        return Err(status::INVALID_DEVICE_REQUEST);
    }
    let answer = k.machine.soc.hdd.unit.image.as_ref().map(xe_machine::disk::Disk::identify).ok_or(status::NO_SUCH_DEVICE)?;
    k.write(buffer, &answer[..answer.len().min(size as usize)]);
    k.words(result, &[status::SUCCESS, RECORD]);
    Ok(())
}

/// Tell everybody who waits for a read or write that it is done. `a` are its
/// arguments, `at` is the file, and `thread` asked for it.
///
/// Without a program's driver it is always done at once. Yet a program that did
/// not want to wait is told that it goes on: some take any other answer for a
/// failure.
pub(super) fn done(k: &mut Kernel, a: &Args, at: u32, result: u32, size: u32, thread: u32) -> Out {
    k.words(a[4], &[result, size]);
    if a[2] != 0 && result == status::SUCCESS {
        // The lowest bit says how the function wants to be called, which makes
        // no difference here.
        k.queue_apc(thread, Apc { at: 0, pc: a[2] & !1, args: [a[3], a[4], 0] });
    }
    k.signal(at + FILE_EVENT, 1);
    if a[1] != 0
        && let Ok(event) = k.object(a[1], None)
    {
        k.signal(event, 1);
    }
    let (port, waits) = k.file(a[0]).map_or((None, true), |(_, f)| (f.port, f.waits));
    if let Some((queue, key)) = port.filter(|_| a[2] == 0 && a[3] != 0) {
        let _ = complete(k, queue, [key, a[3], result, size]);
    }
    if result == status::SUCCESS && !waits { status::PENDING } else { result }.into()
}

/// Leave a message for a thread that waits for something to be done.
fn complete(k: &mut Kernel, queue: u32, message: [u32; 4]) -> Result<u32, u32> {
    if let Some(Body::Completion(messages)) = k.objects.get_mut(&queue).map(|o| &mut o.body) {
        messages.push_back(message);
    }
    k.release_semaphore(queue, 1, 1)
}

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
