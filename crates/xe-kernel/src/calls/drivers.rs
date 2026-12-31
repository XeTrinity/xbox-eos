//! Drivers that programs bring along. Many games have one that keeps files in
//! a part of the hard drive that is theirs to use. It makes a device, and what
//! programs do with files on that are requests to the driver. It can be done
//! with one later and on another thread.
//!
//! The records were observed between such games and a real kernel. Their names
//! and numbers are those of Windows NT, except for the numbers of requests.

use super::Table;
use super::nt::done;
use crate::after::After;
use crate::files::{Data, File, How};
use crate::guest::latin;
use crate::kernel::{Args, Kernel, Out, status};
use crate::objects::{Body, FILE_EVENT, types};
use crate::storage::name_bytes;
use crate::threads::kind;

/// Offsets in a device. What belongs to the driver itself is behind it.
mod device {
    /// Files that are open on it.
    pub const USERS: u32 = 4;
    pub const DRIVER: u32 = 8;
    pub const KIND: u32 = 0x1C;
    pub const QUEUE: u32 = 0x28;
    pub const LOCK: u32 = 0x38;
    pub const SIZE: u32 = 0x50;
}

/// Offsets of functions in a driver.
mod driver {
    pub const DISMOUNT: u32 = 8;
    /// One for each kind of request.
    pub const REQUESTS: u32 = 0xC;
}

/// Offsets in a file's object, which drivers read and write.
mod file {
    pub const DEVICE: u32 = 4;
    /// Eight bytes, and not on a multiple of eight.
    pub const POSITION: u32 = 0x14;
    pub const LOCKS: u32 = 0x24;
    pub const LOCK: u32 = 0x28;
    pub const SIZE: u32 = 0x60;
    /// In its first word: how it may be used, and by whom else.
    pub const DELETES: u32 = 2;
    pub const SHARED: [u32; 3] = [4, 8, 0x10];
    pub const WRITES: u32 = 0x20;
    pub const READS: u32 = 0x40;
    pub const WAITS: u32 = 0x100;
    pub const DIRECT: u32 = 0x400;
}

/// Offsets in a request. The part that is for its one driver is at the end.
mod request {
    pub const RESULT: u32 = 0x10;
    /// How many drivers it goes through, and which one is next.
    pub const DRIVERS: u32 = 0x18;
    pub const BUFFER: u32 = 0x1C;
    /// Where the result goes, then an event to set.
    pub const BLOCK: u32 = 0x20;
    pub const THREAD: u32 = 0x44;
    /// Where its part for the next driver is, then the file.
    pub const PART: u32 = 0x50;
    pub const KIND: u32 = 0x60;
    pub const SIZE: u32 = 0x84;
}

/// Kinds of requests.
mod ask {
    pub const CREATE: u8 = 0;
    pub const CLOSE: u8 = 1;
    pub const READ: u8 = 2;
    pub const WRITE: u8 = 3;
    pub const QUERY: u8 = 4;
    pub const SET: u8 = 5;
    pub const FLUSH: u8 = 6;
    pub const VOLUME: u8 = 7;
    pub const LIST: u8 = 8;
    /// The last handle is closed.
    pub const CLEANUP: u8 = 10;
}

/// Bits of the access that somebody asks for.
mod access {
    pub const READ: u32 = 1 | 0x20;
    pub const WRITE: u32 = 2 | 4;
    pub const DELETE: u32 = 0x1_0000;
    pub const ATTRIBUTES: u32 = 0x10_0080;
    /// Bits that stand for others when it is about files.
    pub const GENERIC: [(u32, u32); 4] =
        [(0x8000_0000, 0x12_0089), (0x4000_0000, 0x12_0116), (0x2000_0000, 0x12_00A0), (0x1000_0000, 0x1F_01FF)];
}

/// Behind a request the kernel keeps an event for who waits for it, and then
/// the name of a file that is to be opened.
const DONE: u32 = request::SIZE;
const NAME: u32 = DONE + 0x10;
/// The option of NtCreateFile to have a file go when it is closed.
const DELETE_ON_CLOSE: u32 = 0x1000;

/// A request that a driver has.
#[derive(Default)]
pub(crate) struct Request {
    /// Gets the result at once, on whatever thread that is.
    told: Option<Asker>,
    /// Somebody waits for it and frees it.
    waited: bool,
    result: Option<[u32; 2]>,
}

xe_state::state!(Request { told, waited, result });

/// Who asked for something without waiting for it: what the call was given, the
/// file and the thread.
#[derive(Default)]
struct Asker {
    args: Args,
    file: u32,
    thread: u32,
}

xe_state::state!(Asker { args, file, thread });

/// What to do with the result of a request, on the thread that asks.
#[derive(Default)]
pub(crate) enum Reply {
    /// The program's call returns it.
    #[default]
    Answer,
    /// And it goes here with the size.
    Write { block: u32 },
    /// And this file is done with.
    Shut { file: u32 },
    /// The driver knows that a file is left, for the last time or not.
    Leave { file: u32, last: bool, then: Box<After> },
    /// The driver has opened a file on this device.
    Open { on: u32, file: u32, then: Opened },
}

xe_state::state_enum!(Reply { Answer, Write { block }, Shut { file }, Leave { file, last, then }, Open { on, file, then } });

/// What a file was opened for.
#[derive(Default)]
pub(crate) enum Opened {
    #[default]
    Delete,
    /// A program, which gets a handle.
    Handle {
        out: u32,
        block: u32,
    },
    Attributes {
        out: u32,
    },
}

xe_state::state_enum!(Opened { Delete, Handle { out, block }, Attributes { out } });

/// What to ask a driver for.
struct Ask {
    kind: u8,
    flags: u32,
    args: [u32; 4],
    buffer: u32,
    /// Where the result goes, if not only to the kernel.
    block: u32,
}

/// How somebody wants to open a file.
pub(super) struct Want {
    pub access: u32,
    pub share: u32,
    pub how: How,
}

pub(super) const TABLE: Table = &[
    (0x37, "IoCreateDevice", |k, a| {
        // (driver, bytes for its own use, name, kind, exclusive, out)
        let name = (a[2] != 0).then(|| latin(&k.counted(a[2])));
        if name.as_ref().is_some_and(|n| k.names.contains_key(&n.to_lowercase())) {
            return status::OBJECT_NAME_COLLISION.into();
        }
        let kind = k.variable(types::DEVICE);
        let made = a[1].checked_add(device::SIZE).filter(|&n| n < 0x1_0000);
        let Some((size, at)) = made.and_then(|size| Some((size, k.create_object(kind, size, Body::Driven)?))) else {
            return status::NO_MEMORY.into();
        };
        const STARTS: u32 = 0x10;
        const EXCLUSIVE: u32 = 8;
        const QUEUE: u32 = 0x14_0000;
        let flags = STARTS | if a[4] != 0 { EXCLUSIVE } else { 0 };
        let own = if a[1] != 0 { at + device::SIZE } else { 0 };
        k.write(at, &vec![0; size as usize]);
        k.words(at, &[3 << 16 | size, 0, a[0], 0, 0, flags, own, a[3] << 24 | 0x100]);
        k.w32(at + device::QUEUE, QUEUE);
        k.empty_list(at + device::QUEUE + 8);
        k.dispatcher(at + device::LOCK, kind::AUTO_EVENT, 1);
        k.name_object(at, name.map(|n| (n, 0)));
        k.w32(a[5], at);
        status::SUCCESS.into()
    }),
    (0x39, "IoDeleteDevice", |k, a| {
        k.delete_device(a[0]);
        Out::Nothing
    }),
    (0x35, "IoCompleteRequest", |k, a| complete(k, a[0])),
    (0x41, "IoInvalidDeviceRequest", |k, a| {
        // (device, request)
        k.words(a[1] + request::RESULT, &[status::INVALID_DEVICE_REQUEST, 0]);
        match complete(k, a[1]) {
            Out::Nothing => status::INVALID_DEVICE_REQUEST.into(),
            stop => stop,
        }
    }),
    // Who shares a file is counted in 7 bytes: those who have it open; who
    // reads, writes and deletes it; and who lets others do that.
    (0x34, "IoCheckShareAccess", |k, a| {
        // (access, sharing, file, counts, whether to count this one)
        let ([open, users @ .., r, w, d], wants) = (counts(k, a[3]), uses(a[0]));
        let shared = [r, w, d];
        mark(k, a[2], a[0], a[1]);
        let refused = (0..3).any(|i| wants[i] && shared[i] < open || a[1] >> i & 1 == 0 && users[i] != 0);
        if refused && wants.contains(&true) {
            return status::SHARING_VIOLATION.into();
        }
        if a[4] != 0 {
            count(k, a[2], a[3], 1);
        }
        status::SUCCESS.into()
    }),
    (0x47, "IoSetShareAccess", |k, a| {
        // (access, sharing, file, counts)
        mark(k, a[2], a[0], a[1]);
        k.write(a[3], &[0; 7]);
        count(k, a[2], a[3], 1);
        Out::Nothing
    }),
    (0x45, "IoRemoveShareAccess", |k, a| {
        // (file, counts)
        count(k, a[0], a[1], -1);
        Out::Nothing
    }),
    (0x109, "ObIsTitleObject", |k, a| k.objects.get(&a[0]).is_some_and(|o| o.title).into()),
];

/// Whether some access is about reading, writing and deleting.
fn uses(wanted: u32) -> [bool; 3] {
    [access::READ, access::WRITE, access::DELETE].map(|bits| wanted & bits != 0)
}

/// Note in a file how it is used and shared.
fn mark(k: &mut Kernel, at: u32, wanted: u32, share: u32) {
    let wants = uses(wanted);
    let mut flags = k.r32(at) & !(file::READS | file::WRITES | file::DELETES);
    if wants.contains(&true) {
        flags &= !file::SHARED.iter().sum::<u32>();
        flags |= (0..3).filter(|i| share >> i & 1 != 0).map(|i| file::SHARED[i]).sum::<u32>();
    }
    let bits = [file::READS, file::WRITES, file::DELETES];
    flags |= (0..3).filter(|&i| wants[i]).map(|i| bits[i]).sum::<u32>();
    k.w32(at, flags);
}

fn counts(k: &mut Kernel, at: u32) -> [u8; 7] {
    *k.bytes(at, 7).first_chunk().unwrap()
}

/// Count a file in or out by what is noted in it. One that nobody reads,
/// writes or deletes does not count.
fn count(k: &mut Kernel, at: u32, share: u32, by: i8) {
    let flags = k.r32(at);
    if flags & (file::READS | file::WRITES | file::DELETES) == 0 {
        return;
    }
    let [r, w, d] = file::SHARED;
    let bits = [u32::MAX, file::READS, file::WRITES, file::DELETES, r, w, d];
    let mut all = counts(k, share);
    for (n, bit) in all.iter_mut().zip(bits) {
        if flags & bit != 0 {
            *n = n.wrapping_add_signed(by);
        }
    }
    k.write(share, &all);
}

/// A driver is done with a request.
fn complete(k: &mut Kernel, at: u32) -> Out {
    let [result, size] = [0, 4].map(|i| k.r32(at + request::RESULT + i));
    let Some(r) = k.requests.get_mut(&at) else {
        return Out::Stop("the kernel does not know this request".into());
    };
    r.result = Some([result, size]);
    let (told, waited) = (r.told.take(), r.waited);
    let block = k.r32(at + request::BLOCK);
    if block != 0 {
        k.words(block, &[result, size]);
    }
    if waited {
        k.signal(at + DONE, 1);
    } else {
        k.requests.remove(&at);
        k.free(at);
    }
    if let Some(Asker { args, file, thread }) = told {
        done(k, &args, file, result, size, thread);
    }
    Out::Nothing
}

/// Give a driver a request about a file of its device. `reply` gets the result
/// on the thread that asks. Without `waits` that can be that it goes on.
fn send(k: &mut Kernel, file: u32, name: &str, ask: Ask, told: Option<Asker>, waits: bool, reply: Reply) {
    const FOR_FILES: u32 = 6 << 16;
    let name = name_bytes(name);
    let Some(at) = k.pool(NAME + 8 + name.len() as u32 + 1) else { return reply.go(k, status::NO_MEMORY, 0) };
    let on = k.r32(file + file::DEVICE);
    let thread = k.current();
    k.write(at, &[0; NAME as usize]);
    k.words(at, &[FOR_FILES | request::SIZE, ask.flags]);
    k.empty_list(at + 8);
    k.w32(at + request::DRIVERS, 1 << 24 | 1 << 16);
    k.w32(at + request::BUFFER, ask.buffer);
    k.w32(at + request::BLOCK, ask.block);
    if ask.block == 0 {
        k.words(at + request::BLOCK, &[at + request::RESULT, at + DONE]);
    }
    k.w32(at + request::THREAD, thread);
    k.words(at + request::PART, &[at + request::KIND, file]);
    k.dispatcher(at + DONE, kind::EVENT, 0);
    let mut args = ask.args;
    if ask.kind == ask::CREATE {
        let length = name.len() as u32;
        k.words(at + NAME, &[length << 16 | (length + 1), at + NAME + 8]);
        k.write(at + NAME + 8, &[&name[..], &[0]].concat());
        args[3] = at + NAME;
    }
    // Bits in the third byte say more about the kind.
    k.w32(at + request::KIND, (ask.kind as u32) << 24);
    k.words(at + request::KIND + 4, &args);
    k.words(at + request::KIND + 0x14, &[on, file]);
    let restarts = ask.kind == ask::LIST && ask.args[2] != 0;
    if restarts {
        k.w8(at + request::KIND + 2, 1);
        k.w32(at + request::KIND + 0xC, 0);
    }
    k.requests.insert(at, Request { told, waited: waits, result: None });
    let owner = k.r32(on + device::DRIVER);
    let function = k.r32(owner + driver::REQUESTS + 4 * ask.kind as u32);
    k.call(function, &[on, at], After::Asked { request: at, waits, reply });
}

/// The driver's function has returned `answer`.
pub(crate) fn asked(k: &mut Kernel, request: u32, waits: bool, reply: Reply, answer: u32) {
    if !waits {
        return reply.go(k, answer, 0);
    }
    if answer != status::PENDING {
        return served(k, request, answer, reply);
    }
    k.then(After::Served { request, answer, reply });
    let _ = k.wait(vec![request + DONE], false, false, None);
}

/// A request that somebody waited for is done.
pub(crate) fn served(k: &mut Kernel, request: u32, answer: u32, reply: Reply) {
    let result = k.requests.remove(&request).and_then(|r| r.result);
    let [result, size] = result.unwrap_or([answer, 0]);
    k.free(request);
    reply.go(k, result, size);
}

impl Reply {
    fn go(self, k: &mut Kernel, result: u32, size: u32) {
        match self {
            Reply::Answer => k.answer(result),
            Reply::Write { block } => {
                k.words(block, &[result, size]);
                k.answer(result);
            }
            Reply::Shut { file } => {
                k.answer(result);
                shut(k, file);
            }
            Reply::Leave { file, last, then } => {
                if last {
                    let users = k.r32(file + file::DEVICE) + device::USERS;
                    let n = k.r32(users);
                    k.w32(users, n.saturating_sub(1));
                }
                then.go(k, result);
            }
            Reply::Open { on, file, then } => {
                if (result as i32) < 0 {
                    let users = k.r32(on + device::USERS);
                    k.w32(on + device::USERS, users.saturating_sub(1));
                    k.release_object(file);
                    return then.go(k, Err(result), size);
                }
                if let Some(Body::File(f)) = k.objects.get_mut(&file).map(|o| &mut o.body) {
                    f.data = Data::Driven;
                }
                then.go(k, Ok(file), size);
            }
        }
    }
}

impl Opened {
    /// Gets the file's object, and what opening it came to.
    fn go(self, k: &mut Kernel, opened: Result<u32, u32>, outcome: u32) {
        match (self, opened) {
            (Opened::Handle { out, block }, opened) => {
                let result = match opened {
                    Ok(at) => {
                        let handle = k.add_handle(at);
                        k.release_object(at);
                        k.w32(out, handle);
                        status::SUCCESS
                    }
                    Err(e) => e,
                };
                k.words(block, &[result, outcome]);
                k.answer(result);
            }
            (_, Err(e)) => k.answer(e),
            (Opened::Attributes { out }, Ok(at)) => {
                const NETWORK_OPEN: u32 = 34;
                const SIZE: u32 = 0x38;
                let ask = Ask { kind: ask::QUERY, flags: 0x12, args: [SIZE, NETWORK_OPEN, 0, 0], buffer: out, block: 0 };
                send(k, at, "", ask, None, true, Reply::Shut { file: at });
            }
            (Opened::Delete, Ok(at)) => {
                k.answer(status::SUCCESS);
                shut(k, at);
            }
        }
    }
}

impl Kernel {
    /// The device with a driver that a path leads to, and what is left of it.
    pub(super) fn driven_path(&self, path: &str) -> Option<(u32, String)> {
        let path = self.resolve(path);
        let ends = path.match_indices('\\').map(|(i, _)| i).chain([path.len()]);
        ends.into_iter().find_map(|end| {
            let at = *self.names.get(&path[..end].to_lowercase())?;
            matches!(self.objects.get(&at)?.body, Body::Driven).then(|| (at, path[end..].to_owned()))
        })
    }

    /// Whether a file is on a device with a driver.
    fn is_driven(&self, at: u32) -> bool {
        matches!(&self.objects.get(&at).map(|o| &o.body), Some(Body::File(File { data: Data::Driven, .. })))
    }

    /// The object behind a handle if it is such a file.
    pub(super) fn driven(&self, handle: u32) -> Option<u32> {
        self.object(handle, None).ok().filter(|&at| self.is_driven(at))
    }

    /// Tell the driver that a file's last handle is closed, or that nobody
    /// uses it any more, and then go on. False if it has none.
    pub(crate) fn leave_driver(&mut self, at: u32, last: bool, then: After) -> bool {
        const FLAGS: u32 = 0xA;
        if !self.is_driven(at) {
            return false;
        }
        let kind = if last { ask::CLOSE } else { ask::CLEANUP };
        let ask = Ask { kind, flags: FLAGS, args: [0; 4], buffer: 0, block: 0 };
        if last && let Some(Body::File(f)) = self.objects.get_mut(&at).map(|o| &mut o.body) {
            f.data = Data::None;
        }
        send(self, at, "", ask, None, true, Reply::Leave { file: at, last, then: Box::new(then) });
        true
    }

    /// Forget the title's drivers and what they were asked for, when none of
    /// its threads run any more.
    pub(crate) fn forget_drivers(&mut self) {
        for r in std::mem::take(&mut self.requests).into_keys() {
            self.free(r);
        }
        for o in self.objects.values_mut() {
            if let Body::File(f) = &mut o.body
                && let Data::Driven = f.data
            {
                f.data = Data::None;
            }
        }
        let devices: Vec<u32> = self.objects.iter().filter(|o| matches!(o.1.body, Body::Driven)).map(|o| *o.0).collect();
        for at in devices {
            self.release_object(at);
        }
    }

    /// Have a driver give up the volume on its device. False if it has none.
    pub(super) fn dismount_driven(&mut self, at: u32) -> bool {
        if !self.objects.get(&at).is_some_and(|o| matches!(o.body, Body::Driven)) {
            return false;
        }
        let owner = self.r32(at + device::DRIVER);
        let function = self.r32(owner + driver::DISMOUNT);
        self.call(function, &[at], After::Answer);
        true
    }
}

/// Have a driver open or make a file.
fn create(k: &mut Kernel, on: u32, path: &str, rest: &str, want: Want, then: Opened) {
    const FLAGS: u32 = 0x16;
    const FILE: u32 = 5 << 16;
    const DIRECT: u32 = 8;
    let file = File::driven(path.to_lowercase(), want.how);
    let mut flags = FILE | if file.waits { file::WAITS } else { 0 };
    if want.how.options & DIRECT != 0 {
        flags |= file::DIRECT;
    }
    let kind = k.variable(types::FILE);
    let Some(at) = k.create_object(kind, file::SIZE, Body::File(file)) else { return then.go(k, Err(status::NO_MEMORY), 0) };
    k.write(at, &[0; file::SIZE as usize]);
    k.words(at, &[flags, on]);
    k.w32(at + file::LOCKS, u32::MAX);
    k.dispatcher(at + file::LOCK, kind::AUTO_EVENT, 0);
    k.dispatcher(at + FILE_EVENT, kind::EVENT, 0);
    let users = k.r32(on + device::USERS);
    k.w32(on + device::USERS, users + 1);

    let generic: u32 = access::GENERIC.iter().filter(|g| want.access & g.0 != 0).map(|g| g.1).fold(0, |a, b| a | b);
    let How { disposition, options, attributes } = want.how;
    let args = [want.access & 0x0FFF_FFFF | generic, disposition << 24 | options & 0xFF_FFFF, attributes << 16 | want.share & 0xFFFF, 0];
    let ask = Ask { kind: ask::CREATE, flags: FLAGS, args, buffer: 0, block: 0 };
    send(k, at, rest, ask, None, true, Reply::Open { on, file: at, then });
}

/// NtCreateFile and NtOpenFile.
pub(super) fn open(k: &mut Kernel, on: u32, path: &str, rest: &str, want: Want, out: u32, block: u32) -> Out {
    create(k, on, path, rest, want, Opened::Handle { out, block });
    Out::Nothing
}

/// NtQueryFullAttributesFile: open it, ask, and close it.
pub(super) fn attributes(k: &mut Kernel, on: u32, path: &str, rest: &str, out: u32) -> Out {
    let want = Want { access: access::ATTRIBUTES, share: 7, how: How::open(crate::files::option::WAIT_QUIETLY) };
    create(k, on, path, rest, want, Opened::Attributes { out });
    Out::Nothing
}

/// NtDeleteFile.
pub(super) fn delete(k: &mut Kernel, on: u32, path: &str, rest: &str) -> Out {
    let how = How::open(DELETE_ON_CLOSE | crate::files::option::WAIT_QUIETLY);
    let want = Want { access: access::DELETE | 0x10_0000, share: 7, how };
    create(k, on, path, rest, want, Opened::Delete);
    Out::Nothing
}

/// Be done with a file that has no handle.
fn shut(k: &mut Kernel, at: u32) {
    k.leave_driver(at, false, After::Release(at));
}

/// NtReadFile and NtWriteFile.
pub(super) fn transfer(k: &mut Kernel, a: &Args, at: u32, write: bool) -> Out {
    const FROM_POSITION: u64 = 0xFFFF_FFFF_FFFF_FFFE;
    const FLAGS: u32 = 0x11;
    let place = if a[7] != 0 { k.r64(a[7]) } else { FROM_POSITION };
    let place = if place == FROM_POSITION { k.r64(at + file::POSITION) } else { place };
    let kind = if write { ask::WRITE } else { ask::READ };
    let ask = Ask { kind, flags: FLAGS, args: [a[6], 0, (place >> 32) as u32, place as u32], buffer: a[5], block: a[4] };
    start(k, a, at, ask)
}

/// NtQueryDirectoryFile.
pub(super) fn list(k: &mut Kernel, a: &Args, at: u32) -> Out {
    const FLAGS: u32 = 0x10;
    let again = k.stack_arg(8) & 0xFF;
    let ask = Ask { kind: ask::LIST, flags: FLAGS, args: [a[6], a[7], again, 0], buffer: a[5], block: a[4] };
    start(k, a, at, ask)
}

/// Ask for something that a program may not want to wait for.
fn start(k: &mut Kernel, a: &Args, at: u32, ask: Ask) -> Out {
    let waits = k.file(a[0]).map_or(true, |(_, f)| f.waits);
    k.w32(at + FILE_EVENT + 4, 0);
    let told = Asker { args: a.clone(), file: at, thread: k.current() };
    send(k, at, "", ask, Some(told), waits, Reply::Answer);
    Out::Nothing
}

/// NtQueryInformationFile and NtSetInformationFile: (handle, status block,
/// data, its size, class).
pub(super) fn information(k: &mut Kernel, a: &Args, at: u32, set: bool) -> Out {
    const FLAGS: u32 = 0x12;
    let kind = if set { ask::SET } else { ask::QUERY };
    now(k, at, Ask { kind, flags: FLAGS, args: [a[3], a[4], 0, 0], buffer: a[2], block: 0 }, a[1])
}

/// NtQueryVolumeInformationFile, with the same arguments.
pub(super) fn volume(k: &mut Kernel, a: &Args, at: u32) -> Out {
    const FLAGS: u32 = 0x10;
    now(k, at, Ask { kind: ask::VOLUME, flags: FLAGS, args: [a[3], a[4], 0, 0], buffer: a[2], block: 0 }, a[1])
}

pub(super) fn flush(k: &mut Kernel, at: u32, block: u32) -> Out {
    const FLAGS: u32 = 0x10;
    now(k, at, Ask { kind: ask::FLUSH, flags: FLAGS, args: [0; 4], buffer: 0, block: 0 }, block)
}

/// Ask for something and wait until it is done.
fn now(k: &mut Kernel, at: u32, ask: Ask, block: u32) -> Out {
    send(k, at, "", ask, None, true, Reply::Write { block });
    Out::Nothing
}

/// The kind of the device that a file is on.
pub(super) fn device_kind(k: &mut Kernel, at: u32) -> u32 {
    let on = k.r32(at + file::DEVICE);
    k.r8(on + device::KIND) as u32
}

/// Where a program is in a file. The driver moves it on.
pub(super) fn position(k: &mut Kernel, at: u32) -> u64 {
    k.r64(at + file::POSITION)
}

pub(super) fn set_position(k: &mut Kernel, at: u32, to: u64) {
    k.w64(at + file::POSITION, to);
}
