//! Loading programs and asking about them.

use super::{COMMAND_LINE, TITLE_HANDLE, Table};
use crate::guest::latin;
use crate::kernel::{Args, Kernel, Out, status};
use crate::memory::{KERNEL, KERNEL_END};
use crate::xex::header;

/// Where a module's record has the address of its header.
const HEADER_OFFSET: u32 = 0x58;
/// How a program's file starts, and where it says how long its header is.
const MAGIC: &[u8] = b"XEX2";
const HEADER_SIZE: u32 = 8;
const SECURITY: u32 = 0x10;

pub(super) const TABLE: Table = &[
    (0x12B, "RtlImageXexHeaderField", |k, a| k.header_field(a[0], a[1]).into()),
    (0x194, "XexCheckExecutablePrivilege", |k, a| {
        const FLAGS: u32 = 0x0003_0000;
        let title = k.variable(TITLE_HANDLE);
        let handle = k.r32(title);
        if handle == 0 {
            return 0.into();
        }
        let header = k.r32(handle + HEADER_OFFSET);
        // Each header field has the privileges of one group of 32.
        let flags = k.header_field(header, FLAGS + ((a[0] / 32) << 8));
        (flags >> (a[0] % 32) & 1).into()
    }),
    (0x195, "XexGetModuleHandle", |k, a| {
        let title = k.variable(TITLE_HANDLE);
        let handle = if a[0] == 0 {
            k.r32(title)
        } else {
            let name = k.string(a[0]);
            k.handle_named(&name).unwrap_or(0)
        };
        k.w32(a[1], handle);
        if handle != 0 { status::SUCCESS } else { status::DLL_NOT_FOUND }.into()
    }),
    (0x19C, "XexPcToFileHeader", |k, a| {
        // (address, out: the handle of the program it is in). Returns where
        // that begins. The kernel is one too (observed).
        let program = k.modules.iter().find(|m| (m.base..m.base + m.size).contains(&a[0])).map(|m| (m.base, m.handle));
        let kernel = (KERNEL..KERNEL_END).contains(&a[0]).then_some((KERNEL, k.kernel_module));
        let (base, handle) = program.or(kernel).unwrap_or((0, 0));
        k.w32(a[1], handle);
        base.into()
    }),
    (0x196, "XexGetModuleSection", |k, a| {
        let name = k.string(a[1]);
        match k.module(a[0]).map(|m| m.xex.resource(&name)) {
            Some(Some((at, size))) => {
                k.w32(a[2], at);
                k.w32(a[3], size);
                status::SUCCESS.into()
            }
            Some(None) => status::NOT_FOUND.into(),
            None => status::INVALID_HANDLE.into(),
        }
    }),
    (0x197, "XexGetProcedureAddress", |k, a| {
        // By number, or by the address of a name.
        let (found, missing) = match u16::try_from(a[1]) {
            Ok(ordinal) => (k.procedure(a[0], ordinal), status::ORDINAL_NOT_FOUND),
            Err(_) => {
                let name = k.string(a[1]);
                (k.module(a[0]).and_then(|m| m.xex.export_named(&name)), status::ENTRYPOINT_NOT_FOUND)
            }
        };
        k.w32(a[2], found.unwrap_or(0));
        if found.is_some() { status::SUCCESS } else { missing }.into()
    }),
    (0x199, "XexLoadImage", |k, a| {
        // (path, flags, version, out). A title's library can have no path.
        const TITLES: u32 = 1;
        let mut path = k.string(a[0]);
        k.note(format!("load {path}"));
        if a[1] & TITLES != 0 && !path.contains('\\') {
            path.insert_str(0, "GAME:\\");
        }
        k.load_library(&path, a[3])
    }),
    // The title itself stays until its process has ended (observed), as other
    // threads can still run in it.
    (0x1A3, "XexUnloadTitleModules", |_, _| status::SUCCESS.into()),
    (0x1A1, "XexUnloadImage", |k, a| {
        k.unload(a[0]);
        status::SUCCESS.into()
    }),
    (0x1A2, "XexUnloadImageAndExitThread", |k, a| {
        // For a thread whose own code is in the library.
        k.unload(a[0]);
        k.end_thread(a[1]);
        Out::Nothing
    }),
    (0x1A9, "RtlImageNtHeader", |k, a| windows_header(k, a[0]).unwrap_or(0).into()),
    (0x19B, "XexLoadImageHeaders", |k, a| {
        // (path, out, room)
        let path = latin(&k.counted(a[0]));
        k.note(format!("look at {path}"));
        let room = a[2] as usize;
        let data = match k.read_path(&path, room.max(0x1000)) {
            Ok(data) => data,
            Err(e) => return e.into(),
        };
        let size = crate::xex::word(&data, HEADER_SIZE as usize).unwrap_or(0) as usize;
        if !data.starts_with(MAGIC) {
            return status::INVALID_IMAGE_FORMAT.into();
        }
        if size > room {
            return status::BUFFER_TOO_SMALL.into();
        }
        let Some(header) = data.get(..size) else { return status::INVALID_IMAGE_FORMAT.into() };
        k.write(a[1], header);
        // In memory this is an address, and only in a file an offset (observed).
        let security = k.r32(a[1] + SECURITY);
        k.w32(a[1] + SECURITY, a[1] + security);
        status::SUCCESS.into()
    }),
    (0x1A4, "XexVerifyImageHeaders", |k, a| {
        // (header, its size): whether it is whole. Who signed it is not
        // looked at, as on consoles that run everything.
        let whole = k.bytes(a[0], 4) == MAGIC && k.r32(a[0] + HEADER_SIZE) <= a[1];
        if whole { status::SUCCESS } else { status::INVALID_IMAGE_FORMAT }.into()
    }),
    (0x275, "XexTransformImageKey", |k, a| {
        // (what the header has about security, from its signature on, its
        // size): put the program's own key in place of the encrypted one.
        const KEY: u32 = crate::xex::KEY as u32 - 8;
        if a[1] < KEY + 16 {
            return status::INVALID_PARAMETER.into();
        }
        let mut sealed = [0; 16];
        k.read(a[0] + KEY, &mut sealed);
        let own = crate::xex::own_key(sealed, &crate::xex::DISCS);
        k.write(a[0] + KEY, &own);
        status::SUCCESS.into()
    }),
    (0x198, "XexLoadExecutable", load_title),
    // Tells a debugger what was loaded in the meantime.
    (0x19F, "XexSendDeferredNotifications", |_, _| Out::Nothing),
    (0x344, "XexShimLock", |_, _| status::SUCCESS.into()),
    (0x1A0, "XexStartExecutable", |k, a| match k.start_title(a[0]) {
        Ok(()) => status::SUCCESS.into(),
        Err(e) => e.into(),
    }),
];

/// Where the header of a Windows program is, if it is one. What counts as one
/// was observed. The numbers in it are little-endian.
fn windows_header(k: &mut Kernel, image: u32) -> Option<u32> {
    const AT: u32 = 0x3C;
    if image == 0 || k.bytes(image, 2) != b"MZ" {
        return None;
    }
    let at = image.wrapping_add(k.r32(image.wrapping_add(AT)).swap_bytes());
    (k.bytes(at, 4) == b"PE\0\0").then_some(at)
}

fn load_title(k: &mut Kernel, a: &Args) -> Out {
    let path = k.string(a[0]);
    k.note(format!("load the title {path}"));
    let whole = k.on_drive(path.clone());
    let game = !k.is_systems(&whole);
    match k.load_image(&path) {
        Ok(handle) if !k.module(handle).map(|m| m.xex.regions()).is_some_and(|allowed| k.fit_title(allowed, game)) => {
            k.unload(handle);
            k.note(format!("{path} is not for this console's region"));
            status::WRONG_REGION.into()
        }
        Ok(handle) => {
            // Its name in quotes (observed).
            let name = path.rsplit('\\').next().unwrap_or(&path);
            let line = k.variable(COMMAND_LINE);
            k.write(line, &[b"\"", name.as_bytes(), b"\"\0"].concat());
            k.modules.iter_mut().filter(|m| m.handle == handle).for_each(|m| m.system = false);
            let title = k.variable(TITLE_HANDLE);
            k.w32(title, handle);
            k.w32_opt(a[1], handle);
            status::SUCCESS.into()
        }
        Err(e) => e.into(),
    }
}

impl Kernel {
    /// The variables that each thread of the title has its own copy of.
    pub fn title_tls(&mut self) -> crate::threads::Tls {
        let title = self.variable(TITLE_HANDLE);
        let handle = self.r32(title);
        if handle == 0 {
            return Default::default();
        }
        // {slots, address, size, size of what is not 0}
        let header = self.r32(handle + HEADER_OFFSET);
        let at = self.header_field(header, header::TLS);
        if at == 0 {
            return Default::default();
        }
        let (from, size, some) = (self.r32(at + 4), self.r32(at + 8), self.r32(at + 0xC));
        crate::threads::Tls { size, data: self.bytes(from, some.min(size) as usize) }
    }

    /// The size of a stack that the title gives none for.
    pub fn title_stack(&mut self) -> u32 {
        let title = self.variable(TITLE_HANDLE);
        let handle = self.r32(title);
        self.module(handle).and_then(|m| m.xex.find(header::STACK_SIZE)).unwrap_or(0x4_0000)
    }

    /// Start the title that was loaded, on a thread of its own that first goes
    /// through the function `startup`.
    fn start_title(&mut self, startup: u32) -> Result<(), u32> {
        let title = self.variable(TITLE_HANDLE);
        let handle = self.r32(title);
        let m = self.module(handle).ok_or(status::INVALID_HANDLE)?;
        let entry = m.xex.entry.ok_or(status::INVALID_PARAMETER)?;
        let stack = self.title_stack();
        self.note(format!("start {} at {entry:#x} through {startup:#x}", self.module(handle).unwrap().name));
        let kind = self.variable(crate::objects::types::THREAD);
        let at = self.create_object(kind, crate::threads::THREAD_SIZE, crate::objects::Body::Plain).ok_or(status::NO_MEMORY)?;
        let tls = self.title_tls();
        // Games look the size up there for the stacks they make themselves.
        const STACK_SIZE: u32 = 0x1C;
        self.w32(self.title_process + STACK_SIZE, stack);
        let start = crate::threads::Start { system: false, suspended: false, stack, pc: entry, args: [0, 0], cpu: 0, tls };
        if !self.start_thread(at, start) {
            return Err(status::NO_MEMORY);
        }
        if startup != 0 {
            self.begin_with(at, startup);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::Update;

    #[test]
    fn only_a_windows_program_has_its_header() {
        let mut k = Kernel::new(Update::default(), 0).unwrap();
        let at = k.pool(0x100).unwrap();
        assert_eq!(windows_header(&mut k, 0), None);
        assert_eq!(windows_header(&mut k, at), None);
        k.write(at, b"MZ");
        k.write(at + 0x3C, &0x80u32.to_le_bytes());
        assert_eq!(windows_header(&mut k, at), None);
        k.write(at + 0x80, b"PE\0\0");
        assert_eq!(windows_header(&mut k, at), Some(at + 0x80));
        assert_eq!(k.fault, None);
    }
}
