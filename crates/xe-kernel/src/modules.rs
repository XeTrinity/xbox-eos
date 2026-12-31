//! Programs in memory: loading them and tying them to what they import.
//!
//! A program names the media it may start from, and the real kernel refuses one
//! on a disc that is made only for downloads. This one starts it, as the
//! kernels of images made by xeBuild do. Signatures are not checked either. The
//! region is, as on a console, which the user can choose.

use crate::after::After;
use crate::kernel::{Kernel, Out, status};
use crate::memory::{Area, LARGE, PAGE, protect};
use crate::xex::{Kind, Xex, flags, header};

/// What the kernel is called where programs import from it, and the highest
/// number that something in it has.
const KERNEL: &str = "xboxkrnl.exe";
const LAST_ORDINAL: u32 = 0x3A3;
/// The update's system layer, which all other programs use.
const SYSTEM: &str = "xam.xex";
/// Images from here on have small pages.
const SMALL_PAGES: u32 = 0x9000_0000;
/// Size of a module's record, whose address is the module's handle.
pub const RECORD: u32 = 0x68;

/// Offsets in the record, which programs read some of. From the Xenia
/// project (`kernel_module.h`).
mod record {
    pub const BASE: u32 = 0x18;
    pub const IMAGE: u32 = 0x1C;
    pub const SIZE: u32 = 0x20;
    pub const NAME: u32 = 0x2C;
    pub const ENTRY: u32 = 0x3C;
    pub const COUNT: u32 = 0x40;
    pub const HEADER: u32 = 0x58;
}

/// What a program's entry is told.
const ATTACH: u32 = 1;

#[derive(Default)]
pub struct Module {
    /// In lower case, with its ending.
    pub name: String,
    pub base: u32,
    pub size: u32,
    /// The address of its record.
    pub handle: u32,
    /// Where its header is.
    pub header: u32,
    pub xex: Xex,
    pub count: u32,
    /// Whether it stays when the title ends.
    pub system: bool,
}

xe_state::state!(Module { name, base, size, handle, header, xex, count, system });

impl Kernel {
    pub fn module(&self, handle: u32) -> Option<&Module> {
        self.modules.iter().find(|m| m.handle == handle)
    }

    pub fn module_named(&self, name: &str) -> Option<&Module> {
        let name = name.to_lowercase();
        self.modules.iter().find(|m| m.name == name)
    }

    /// The handle of a program, or of the kernel, which programs can look
    /// functions up in as well.
    pub fn handle_named(&self, name: &str) -> Option<u32> {
        if name.eq_ignore_ascii_case(KERNEL) { Some(self.kernel_module) } else { self.module_named(name).map(|m| m.handle) }
    }

    /// The address of what a program or the kernel has under a number.
    pub fn procedure(&self, handle: u32, ordinal: u16) -> Option<u32> {
        if handle != self.kernel_module {
            return self.module(handle)?.xex.export(ordinal);
        }
        // Those that are not written stop the machine when they are used.
        let ordinal = ordinal as u32;
        let variable = self.is_variable(ordinal);
        (1..=LAST_ORDINAL).contains(&ordinal).then(|| self.export(ordinal, !variable))
    }

    /// Whether a page of a program can be written to. None if the address is
    /// not in one.
    pub fn is_writable(&self, ea: u32) -> Option<bool> {
        let sections = self.modules.iter().flat_map(|m| &m.xex.sections);
        sections.into_iter().find(|s| ea.wrapping_sub(s.start) < s.size).map(|s| s.kind == Kind::Data)
    }

    /// Load a program from a path, without starting it. Returns its handle.
    pub fn load_image(&mut self, path: &str) -> Result<u32, u32> {
        // A name alone is one of the system's own.
        let whole = if path.contains('\\') { self.on_drive(path.to_owned()) } else { format!("\\SystemRoot\\{path}") };
        let data = self.read_path(&whole, usize::MAX)?;
        let name = path.rsplit('\\').next().unwrap_or(path).to_lowercase();
        self.load_program(&name, &data).inspect_err(|e| self.note(format!("{path} was not loaded: {e:#x}")))
    }

    pub fn load_program(&mut self, name: &str, data: &[u8]) -> Result<u32, u32> {
        let xex = Xex::parse(data).map_err(|e| {
            self.note(format!("{name}: {e}"));
            status::DLL_NOT_FOUND
        })?;
        for l in xex.libraries.iter().filter(|l| l.name != KERNEL) {
            if self.module_named(&l.name).is_none() {
                self.note(format!("{name} needs {}, which is not loaded", l.name));
                return Err(status::DLL_NOT_FOUND);
            }
        }
        let size = xex.image.len() as u32;
        let page = if xex.base >= SMALL_PAGES { PAGE } else { LARGE };
        let area = Area { start: 0, end: 0, page };
        self.memory.reserve(area, xex.base, size, protect::READ_WRITE, false).ok_or(status::CONFLICTING_ADDRESSES)?;
        if !self.memory.commit(xex.base, size, protect::READ_WRITE) {
            self.memory.release(xex.base);
            return Err(status::NO_MEMORY);
        }
        self.tidy();
        self.write(xex.base, &xex.image);
        let wide: Vec<u8> = name.encode_utf16().flat_map(u16::to_be_bytes).collect();
        let tied = self.tie(name, &xex);
        let rooms = [RECORD, xex.header.len() as u32, wide.len() as u32 + 2].map(|size| self.pool(size));
        let (Ok(()), [Some(handle), Some(header), Some(text)]) = (tied, rooms) else {
            rooms.into_iter().flatten().for_each(|at| _ = self.free(at));
            self.memory.release(xex.base);
            return Err(tied.err().unwrap_or(status::NO_MEMORY));
        };
        self.write(header, &xex.header);
        // In memory this is an address, and only in a file an offset (observed).
        const SECURITY: u32 = 0x10;
        let security = self.r32(header + SECURITY);
        self.w32(header + SECURITY, header + security);
        self.write(text, &wide);
        self.words(handle + record::BASE, &[xex.base]);
        self.w32(handle + record::IMAGE, xex.base);
        self.w32(handle + record::SIZE, size);
        self.words(handle + record::NAME, &[(wide.len() as u32) << 16 | (wide.len() as u32 + 2), text]);
        self.w32(handle + record::ENTRY, xex.entry.unwrap_or(0));
        self.w16(handle + record::COUNT, 1);
        self.w32(handle + record::HEADER, header);
        self.note(format!("{name} is at {:#x}", xex.base));
        let system = self.me().system;
        self.modules.push(Module { name: name.into(), base: xex.base, size, handle, header, xex, count: 1, system });
        Ok(handle)
    }

    /// Fill in the addresses of what a program imports.
    fn tie(&mut self, name: &str, xex: &Xex) -> Result<(), u32> {
        for l in &xex.libraries {
            for i in &l.imports {
                let ordinal = i.ordinal as u32;
                let to = match self.module_named(&l.name) {
                    None => self.export(ordinal, i.thunk.is_some()),
                    Some(m) => match m.xex.export(i.ordinal) {
                        Some(at) => at,
                        None => {
                            self.note(format!("{name} needs {ordinal:#x} from {}, which has no such thing", l.name));
                            return Err(status::ORDINAL_NOT_FOUND);
                        }
                    },
                };
                self.w32(i.slot, to);
                if let Some(thunk) = i.thunk {
                    // lis r11; ori r11; mtctr r11; bctr
                    self.words(thunk, &[0x3D60_0000 | to >> 16, 0x616B_0000 | to & 0xFFFF, 0x7D69_03A6, 0x4E80_0420]);
                }
            }
        }
        Ok(())
    }

    /// Load a library for a program that asked for it, and let it set itself
    /// up. The handle goes to `out`.
    pub fn load_library(&mut self, path: &str, out: u32) -> Out {
        let name = path.rsplit('\\').next().unwrap_or(path).to_lowercase();
        if name == KERNEL {
            self.w32_opt(out, self.kernel_module);
            return status::SUCCESS.into();
        }
        if let Some(m) = self.modules.iter_mut().find(|m| m.name == name) {
            m.count += 1;
            let handle = m.handle;
            self.w32_opt(out, handle);
            return status::SUCCESS.into();
        }
        let handle = match self.load_image(path) {
            Ok(h) => h,
            Err(e) => return e.into(),
        };
        let m = self.module(handle).unwrap();
        let entry = m.xex.entry.filter(|_| m.xex.flags & flags::DLL != 0);
        self.w32_opt(out, handle);
        let Some(entry) = entry else { return status::SUCCESS.into() };
        self.call(entry, &[handle, ATTACH, 0], After::Attached { handle, out });
        Out::Nothing
    }

    /// A library's entry has returned: 0 if it does not want to be loaded.
    pub(crate) fn attached(&mut self, handle: u32, out: u32, ok: u32) {
        self.answer(if ok != 0 { status::SUCCESS } else { status::UNSUCCESSFUL });
        if ok == 0 {
            self.unload(handle);
            self.w32_opt(out, 0);
        }
    }

    pub fn unload(&mut self, handle: u32) {
        let Some(i) = self.modules.iter().position(|m| m.handle == handle) else { return };
        if self.modules[i].name == SYSTEM {
            // It gives itself back now and then, and has to stay.
            return;
        }
        self.modules[i].count -= 1;
        if self.modules[i].count == 0 {
            self.remove(i);
        }
    }

    fn remove(&mut self, i: usize) {
        let m = self.modules.remove(i);
        self.memory.release(m.base);
        let text = self.r32(m.handle + record::NAME + 4);
        for at in [m.header, text, m.handle] {
            self.free(at);
        }
    }

    /// Unload everything that belongs to the title.
    pub(crate) fn unload_title(&mut self) {
        while let Some(i) = self.modules.iter().position(|m| !m.system) {
            self.remove(i);
        }
        let title = self.variable(crate::calls::TITLE_HANDLE);
        self.w32(title, 0);
    }

    /// A field of a program's header: its value, the address of its value, or
    /// the address of what it stands for, depending on the lowest byte.
    pub fn header_field(&mut self, header: u32, id: u32) -> u32 {
        let count = self.r32(header + 0x14).min(0x100);
        for i in 0..count {
            let at = header + 0x18 + 8 * i;
            if self.r32(at) == id {
                return match id & 0xFF {
                    0 => self.r32(at + 4),
                    1 => at + 4,
                    _ => header + self.r32(at + 4),
                };
            }
        }
        0
    }

    /// Start the update's system layer: load it and call its entry on a
    /// thread of the system.
    pub fn start_system(&mut self) -> Result<(), String> {
        if self.machine.soc.hdd.unit.image.is_some() {
            crate::calls::has_hard_drive(self);
        }
        let failed = |k: &Kernel, e| format!("the system layer was not loaded ({e:#x}): {:?}", k.log.last());
        let handle = self.load_image(SYSTEM).map_err(|e| failed(self, e))?;
        let entry = self.module(handle).unwrap().xex.find(header::ENTRY).ok_or("the system layer has no entry")?;
        let start =
            crate::threads::Start { system: true, suspended: false, stack: 0x1_0000, pc: 0, args: [0, 0], cpu: 0, tls: Default::default() };
        let kind = self.variable(crate::objects::types::THREAD);
        let at = self.create_object(kind, crate::threads::THREAD_SIZE, crate::objects::Body::Plain).ok_or("no memory")?;
        if !self.start_thread(at, start) {
            return Err("no memory for the first thread".into());
        }
        let context = &mut self.thread(at).unwrap().context;
        context.pc = entry as u64;
        context.gpr[3..6].copy_from_slice(&[handle as u64, ATTACH as u64, 0]);
        self.tidy();
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::update::Update;
    use crate::xex::header;

    const HEADER: usize = 0x300;
    const SECURITY: usize = 0x40;

    fn put(file: &mut [u8], at: usize, words: &[u32]) {
        for (to, word) in file[at..].as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *to = word.to_be_bytes();
        }
    }

    /// A program without code for the regions `allowed`.
    pub fn title(base: u32, allowed: u32) -> Vec<u8> {
        const FORMAT: usize = 0x200;
        let mut file = vec![0; HEADER + LARGE as usize];
        let mut put = |at, words: &[u32]| put(&mut file, at, words);
        put(0, &[u32::from_be_bytes(*b"XEX2"), 0, HEADER as u32, 0, SECURITY as u32, 1]);
        put(0x18, &[header::FILE_FORMAT, FORMAT as u32]);
        put(FORMAT, &[8]);
        put(SECURITY + 4, &[LARGE]);
        put(SECURITY + 0x110, &[base]);
        put(SECURITY + 0x178, &[allowed]);
        file
    }

    /// One that imports something from `other.xex`.
    fn program(base: u32) -> Vec<u8> {
        const IMPORTS: usize = 0x210;
        let mut file = title(base, u32::MAX);
        let mut put = |at, words: &[u32]| put(&mut file, at, words);
        put(0x14, &[2]);
        put(0x20, &[header::IMPORTS, IMPORTS as u32]);
        let name = b"other.xex\0\0\0".as_chunks::<4>().0.iter().map(|&w| u32::from_be_bytes(w));
        put(IMPORTS, &[12 + 12 + 0x2C, 12, 1]);
        put(IMPORTS + 12, &name.collect::<Vec<_>>());
        put(IMPORTS + 24, &[0x2C]);
        put(IMPORTS + 24 + 0x24, &[1, base]);
        put(HEADER, &[5]);
        file
    }

    #[test]
    fn a_program_that_is_unloaded_leaves_nothing_in_the_pool() {
        let mut k = Kernel::new(Update::default(), 0).unwrap();
        let before = k.pool.sizes.clone();
        let handle = k.load_program("test.xex", &title(0x8800_0000, u32::MAX)).unwrap();
        assert_ne!(k.pool.sizes, before);
        k.unload(handle);
        assert_eq!(k.pool.sizes, before);
    }

    #[test]
    fn a_library_that_does_not_load_leaves_its_place_free() {
        let mut k = Kernel::new(Update::default(), 0).unwrap();
        k.modules.push(Module { name: "other.xex".into(), ..Module::default() });
        for _ in 0..2 {
            assert_eq!(k.load_program("test.xex", &program(0x8800_0000)), Err(status::ORDINAL_NOT_FOUND));
        }
    }
}
