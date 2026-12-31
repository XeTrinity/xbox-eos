//! Unpacking for programs (LDI, "LZX decompression interface"). The functions
//! are those of Microsoft's cabinet tools for Windows.

use super::Table;
use crate::kernel::{Kernel, Out};
use crate::lzx::Unpacker;

mod result {
    pub const OK: u32 = 0;
    pub const NO_MEMORY: u32 = 1;
    pub const BAD_PARAMETERS: u32 = 2;
    pub const FAILURE: u32 = 4;
}

pub(super) const TABLE: Table = &[
    (0xB6, "LDICreateDecompression", |k, a| {
        // (out: the most bytes a call unpacks, {window, processor}, two
        // functions for memory, memory, out: its size, out: handle). Memory
        // comes from the kernel's pool.
        const MOST: u32 = 0x8000;
        let window = k.r32(a[1]);
        k.w32(a[0], MOST);
        k.w32_opt(a[5], window + MOST);
        if a[6] == 0 {
            return result::OK.into();
        }
        let Ok(unpacker) = Unpacker::new(window as usize) else { return result::BAD_PARAMETERS.into() };
        let Some(at) = k.pool(16) else { return result::NO_MEMORY.into() };
        k.w32(at, window);
        k.devices.unpackers.insert(at, unpacker);
        k.w32(a[6], at);
        result::OK.into()
    }),
    (0xB7, "LDIDecompress", |k, a| {
        // (handle, data, its size, out, in and out: the size there)
        let data = k.bytes(a[1], a[2] as usize);
        let size = k.r32(a[4]) as usize;
        let Some(unpacker) = k.devices.unpackers.get_mut(&a[0]) else { return result::BAD_PARAMETERS.into() };
        let out = match unpacker.next(&data, size) {
            Ok(out) => out.to_vec(),
            Err(e) => {
                k.note(e);
                return result::FAILURE.into();
            }
        };
        k.write(a[3], &out);
        k.w32(a[4], out.len() as u32);
        result::OK.into()
    }),
    (0x2E2, "LDIResetDecompression", |k, a| {
        let window = k.r32(a[0]);
        match (k.devices.unpackers.get_mut(&a[0]), Unpacker::new(window as usize)) {
            (Some(old), Ok(new)) => *old = new,
            _ => return result::BAD_PARAMETERS.into(),
        }
        result::OK.into()
    }),
    (0xB8, "LDIDestroyDecompression", |k, a| destroy(k, a[0])),
];

fn destroy(k: &mut Kernel, at: u32) -> Out {
    if k.devices.unpackers.remove(&at).is_none() {
        return result::BAD_PARAMETERS.into();
    }
    k.free(at);
    result::OK.into()
}
