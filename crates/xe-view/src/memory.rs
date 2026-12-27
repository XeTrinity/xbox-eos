//! How much memory the emulator takes.

use std::sync::atomic::Ordering::Relaxed;

use xe_gpu::host::Card;

/// In bytes; 0 where it is not known.
#[derive(Clone, Copy, Default, Debug)]
pub struct Memory {
    /// The whole program, in the computer's memory.
    pub program: u64,
    /// What it has set aside on the graphics card, and the textures in that.
    pub card: u64,
    pub textures: u64,
}

impl Memory {
    pub fn now(card: Option<&Card>) -> Memory {
        Memory {
            program: program().unwrap_or(0),
            card: card.and_then(|c| c.device.generate_allocator_report()).map_or(0, |r| r.total_reserved_bytes),
            textures: card.map_or(0, |c| c.timings.texture_bytes.load(Relaxed)),
        }
    }
}

#[cfg(windows)]
fn program() -> Option<u64> {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    let mut m = PROCESS_MEMORY_COUNTERS::default();
    m.cb = size_of_val(&m) as u32;
    // SAFETY: it writes to `m` at most the size it is told.
    let known = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb) } != 0;
    known.then_some(m.WorkingSetSize as u64)
}

#[cfg(target_os = "linux")]
fn program() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let kilobytes = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    Some(kilobytes.trim().strip_suffix(" kB")?.parse::<u64>().ok()? << 10)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn program() -> Option<u64> {
    None
}
