//! Objects, the handles programs have for them, and their names.
//!
//! In memory an object has 16 bytes in front of it: how often it is in use,
//! how many handles there are, its type, and flags. A type is a record of 7
//! words that begins with functions for its objects; the ones of types that a
//! program made itself are called here.

use std::collections::VecDeque;

use crate::after::After;
use crate::calls;
use crate::files::File;
use crate::kernel::{Kernel, status};
use crate::threads::kind;

/// The kernel's own types, by the number of the variable they are in.
pub mod types {
    pub const EVENT: u32 = 0x0E;
    pub const MUTANT: u32 = 0x12;
    pub const SEMAPHORE: u32 = 0x17;
    pub const THREAD: u32 = 0x1B;
    pub const TIMER: u32 = 0x1C;
    pub const COMPLETION: u32 = 0x36;
    pub const DEVICE: u32 = 0x3A;
    pub const FILE: u32 = 0x3E;
    pub const DIRECTORY: u32 = 0x106;
    pub const LINK: u32 = 0x112;
    pub const ALL: [(u32, &[u8; 4]); 10] = [
        (COMPLETION, b"IoCo"),
        (EVENT, b"Even"),
        (MUTANT, b"Muta"),
        (SEMAPHORE, b"Sema"),
        (THREAD, b"Thre"),
        (TIMER, b"Time"),
        (DEVICE, b"Devi"),
        (FILE, b"File"),
        (DIRECTORY, b"Dire"),
        (LINK, b"Symb"),
    ];
}

/// Offsets in a type.
mod record {
    pub const CLOSE: u32 = 8;
    pub const DELETE: u32 = 0xC;
    /// What to wait for in place of the object: an offset in it or an address.
    pub const WAIT: u32 = 0x14;
    pub const TAG: u32 = 0x18;
}

const HEADER: u32 = 0x10;
/// Where a file's object has the event that tells it is done.
pub const FILE_EVENT: u32 = 0x38;
const CURRENT_THREAD: u32 = 0xFFFF_FFFE;
/// Root "directories" for names in an attributes record.
const DOS_DEVICES: u32 = 0xFFFF_FFFD;
const NAMED_OBJECTS: u32 = 0xFFFF_FFFC;
/// The object stays when its last handle is closed.
pub const PERMANENT: u32 = 0x10;

#[derive(Default)]
pub enum Body {
    /// All there is of it is in memory.
    #[default]
    Plain,
    File(File),
    Link(String),
    /// A device that can answer nothing but this status.
    Absent(u32),
    DiscDrive,
    /// This part of a USB drive.
    Part(usize),
    /// A device whose driver a program brought.
    Driven,
    /// Messages that wait for a thread: four words each.
    Completion(VecDeque<[u32; 4]>),
}

xe_state::state_enum!(Body { Plain, File(file), Link(to), Absent(status), DiscDrive, Part(part), Driven, Completion(messages) });

#[derive(Default)]
pub struct Object {
    /// The address of its type.
    pub kind: u32,
    pub name: Option<String>,
    pub body: Body,
    /// Whether the title made it.
    pub title: bool,
}

xe_state::state!(Object { kind, name, body, title });

impl Kernel {
    pub(crate) fn start_types(&mut self) {
        for (ordinal, tag) in types::ALL {
            let at = self.variable(ordinal);
            self.write(at + record::TAG, tag);
        }
        let file = self.variable(types::FILE);
        self.w32(file + record::WAIT, FILE_EVENT);
    }

    /// Make an object. Whoever asks for it holds the first reference.
    pub fn create_object(&mut self, kind: u32, size: u32, body: Body) -> Option<u32> {
        let at = self.pool(size.checked_add(HEADER)?)? + HEADER;
        self.words(at - HEADER, &[1, 0, kind, 0]);
        // The first objects are made before there are any threads.
        let maker = self.cpus.get(self.here()).and_then(|c| self.threads.get(&c.thread));
        let title = maker.is_some_and(|t| !t.system);
        self.objects.insert(at, Object { kind, name: None, body, title });
        Some(at)
    }

    pub fn reference(&mut self, at: u32) {
        let n = self.r32(at - HEADER);
        self.w32(at - HEADER, n + 1);
    }

    /// Drop a reference, and the object with the last one.
    pub fn release_object(&mut self, at: u32) {
        let Some(o) = self.objects.get(&at) else { return };
        let kind = o.kind;
        let n = self.r32(at - HEADER).saturating_sub(1);
        self.w32(at - HEADER, n);
        if n != 0 {
            return;
        }
        if self.leave_driver(at, true, After::ReleaseLast(at)) {
            return;
        }
        let o = self.objects.remove(&at).unwrap();
        if let Some(name) = o.name {
            self.names.remove(&name);
        }
        self.timers.remove(&at);
        self.ended.remove(&at);
        if let Body::File(File { data, port, device, .. }) = o.body {
            self.leave(&data);
            if let Some(device) = device {
                self.release_object(device);
            }
            if let Some((queue, _)) = port {
                self.release_object(queue);
            }
        }
        let delete = self.r32(kind + record::DELETE);
        if delete != 0 {
            self.call(delete, &[at], After::Free(at - HEADER));
        } else {
            self.free(at - HEADER);
        }
    }

    /// Drop an object whose last reference is gone, now that its driver knows.
    pub(crate) fn release_last(&mut self, at: u32) {
        self.w32(at - HEADER, 1);
        self.release_object(at);
    }

    pub fn add_handle(&mut self, at: u32) -> u32 {
        let base = if self.me().system { 0xFA00_0000 } else { 0xF800_0000 };
        let taken = self.handles.range(base..).map(|(&h, _)| h);
        let handle = (base + 4..).step_by(4).zip(taken.chain([0])).find(|(free, h)| free != h).unwrap().0;
        self.handles.insert(handle, at);
        self.post_handle(handle, at);
        self.reference(at);
        let n = self.r32(at - HEADER + 4);
        self.w32(at - HEADER + 4, n + 1);
        handle
    }

    /// Tell the functions that programs have on their own processor what a
    /// handle is for. Only events and semaphores: they are small, so their memory
    /// stays readable when a handle is closed that is in use elsewhere.
    fn post_handle(&mut self, handle: u32, at: u32) {
        let kinds = [types::EVENT, types::SEMAPHORE].map(|n| self.variable(n));
        let at = if self.objects.get(&at).is_some_and(|o| kinds.contains(&o.kind)) { at } else { 0 };
        if let Some(entry) = calls::handle(handle) {
            self.w32(self.posted + entry, at);
        }
    }

    pub fn close(&mut self, handle: u32) -> Result<(), u32> {
        let at = self.handles.remove(&handle).ok_or(status::INVALID_HANDLE)?;
        self.post_handle(handle, 0);
        let n = self.r32(at - HEADER + 4).saturating_sub(1);
        self.w32(at - HEADER + 4, n);
        let flags = self.r32(at - HEADER + 0xC);
        let o = self.objects.get_mut(&at).ok_or(status::INVALID_HANDLE)?;
        let kind = o.kind;
        if n == 0
            && flags & PERMANENT == 0
            && let Some(name) = o.name.take()
        {
            self.names.remove(&name);
        }
        let close = self.r32(kind + record::CLOSE);
        if n == 0 && close != 0 {
            self.call(close, &[at], After::Release(at));
        } else if n != 0 || !self.leave_driver(at, false, After::Release(at)) {
            self.release_object(at);
        }
        Ok(())
    }

    /// The object a handle is for. With a type it has to be of that.
    pub fn object(&self, handle: u32, kind: Option<u32>) -> Result<u32, u32> {
        if handle == CURRENT_THREAD {
            return Ok(self.current());
        }
        let at = *self.handles.get(&handle).ok_or(status::INVALID_HANDLE)?;
        match kind {
            Some(k) if self.objects.get(&at).is_none_or(|o| o.kind != k) => Err(status::OBJECT_TYPE_MISMATCH),
            _ => Ok(at),
        }
    }

    pub fn file(&mut self, handle: u32) -> Result<(u32, &mut File), u32> {
        let at = self.object(handle, None)?;
        match self.objects.get_mut(&at).map(|o| &mut o.body) {
            Some(Body::File(f)) => Ok((at, f)),
            _ => Err(status::OBJECT_TYPE_MISMATCH),
        }
    }

    /// What a wait for this object has to wait for.
    pub fn waitable(&mut self, at: u32) -> u32 {
        let Some(o) = self.objects.get(&at) else { return at };
        let kind = o.kind;
        match self.r32(kind + record::WAIT) {
            0 => at,
            o @ 1..0x1_0000 => at + o,
            other => other,
        }
    }

    /// The full path for one that may begin with a drive, like `d:\file`. The
    /// system and the title each have their own drives.
    pub fn on_drive(&mut self, path: String) -> String {
        let drives = if self.me().system { "\\system??\\" } else { "\\??\\" };
        if path.starts_with('\\') { path } else { drives.to_owned() + &path }
    }

    /// The name in an attributes record {root, name, flags}, if there is one.
    pub fn attributes(&mut self, at: u32) -> Option<(String, u32)> {
        if at == 0 {
            return None;
        }
        let (root, name, flags) = (self.r32(at), self.r32(at + 4), self.r32(at + 8));
        if name == 0 {
            return None;
        }
        Some((self.rooted(root, name), flags))
    }

    /// The path for a counted text below a root.
    pub fn rooted(&mut self, root: u32, name: u32) -> String {
        let name = crate::guest::latin(&self.counted(name));
        match root {
            _ if name.starts_with('\\') => name,
            DOS_DEVICES => self.on_drive(name),
            NAMED_OBJECTS => "\\basenamedobjects\\".to_owned() + &name,
            _ => name,
        }
    }

    /// Make an object that programs open by handle, or open the one that has
    /// the name already. `fill` writes what is in it.
    pub fn new_handle(&mut self, out: u32, attributes: u32, ordinal: u32, size: u32, fill: impl FnOnce(&mut Kernel, u32)) -> u32 {
        const OPEN_IF: u32 = 0x80;
        let kind = self.variable(ordinal);
        let named = self.attributes(attributes);
        if let Some((name, flags)) = &named
            && let Some(&at) = self.names.get(&name.to_lowercase())
        {
            if self.objects[&at].kind != kind {
                return status::OBJECT_TYPE_MISMATCH;
            }
            if flags & OPEN_IF == 0 {
                return status::OBJECT_NAME_COLLISION;
            }
            let handle = self.add_handle(at);
            self.w32(out, handle);
            return status::OBJECT_NAME_EXISTS;
        }
        let Some(at) = self.create_object(kind, size, Body::Plain) else { return status::NO_MEMORY };
        fill(self, at);
        self.name_object(at, named);
        let handle = self.add_handle(at);
        self.release_object(at);
        self.w32(out, handle);
        status::SUCCESS
    }

    pub fn name_object(&mut self, at: u32, named: Option<(String, u32)>) {
        let Some((name, flags)) = named else { return };
        let name = name.to_lowercase();
        self.w32(at - HEADER + 0xC, flags & PERMANENT);
        self.objects.get_mut(&at).unwrap().name = Some(name.clone());
        self.names.insert(name, at);
    }

    /// Write the start of an object that can be waited for.
    pub fn dispatcher(&mut self, at: u32, kind: u8, state: u32) {
        self.words(at, &[(kind as u32) << 24, state]);
        self.empty_list(at + 8);
    }

    pub fn put_mutant(&mut self, at: u32, owned: bool) {
        self.dispatcher(at, kind::MUTANT, !owned as u32);
        let owner = if owned { self.current() } else { 0 };
        self.w32(at + 0x18, owner);
    }

    /// Give a mutant back that the calling thread owns. Returns the state it had.
    pub fn release_mutant(&mut self, at: u32, boost: i32) -> Result<u32, u32> {
        if self.r32(at + 0x18) != self.current() {
            return Err(status::MUTANT_NOT_OWNED);
        }
        let state = self.r32(at + 4).wrapping_add(1);
        if state == 1 {
            self.w32(at + 0x18, 0);
        }
        Ok(self.signal_with(at, state, boost))
    }

    pub fn release_semaphore(&mut self, at: u32, count: u32, boost: i32) -> Result<u32, u32> {
        let (state, most) = (self.r32(at + 4), self.r32(at + 0x10));
        match state.checked_add(count).filter(|&n| n <= most) {
            Some(n) => Ok(self.signal_with(at, n, boost)),
            None => Err(status::SEMAPHORE_LIMIT_EXCEEDED),
        }
    }
}
