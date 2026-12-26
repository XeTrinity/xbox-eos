//! The guide button of Xbox controllers on Windows, which `gilrs` does not tell of.
//!
//! `XInputGetState` leaves the button out. The function with ordinal 100 in the same
//! library has it as bit 0x400. Microsoft does not document that one; SDL uses it
//! too, and calls it `XInputGetStateEx`.

#[cfg(not(windows))]
pub fn reader() -> Box<dyn FnMut(f64) -> bool> {
    Box::new(|_| false)
}

#[cfg(windows)]
pub fn reader() -> Box<dyn FnMut(f64) -> bool> {
    let Some(get) = get_state() else { return Box::new(|_| false) };
    // Asking for a controller that is not there can take 2 ms, so that is not done for every
    // picture, and seldom for all of them in the same one.
    let mut ask_from = [f64::NEG_INFINITY; 4];
    Box::new(move |now| {
        let mut down = false;
        for (user, from) in ask_from.iter_mut().enumerate().filter(|(_, from)| **from <= now) {
            let mut state = State::default();
            // SAFETY: `State` is as long as what the function writes, and it keeps nothing.
            if unsafe { get(user as u32, &mut state) } == 0 {
                down |= state.buttons & GUIDE != 0;
            } else {
                *from = now + 1.0 + user as f64 / 4.0;
            }
        }
        down
    })
}

#[cfg(windows)]
const GUIDE: u16 = 0x400;

/// `XINPUT_STATE` with four more bytes, which only this function writes.
#[cfg(windows)]
#[repr(C)]
#[derive(Default)]
struct State {
    packet: u32,
    buttons: u16,
    triggers: [u8; 2],
    sticks: [i16; 4],
    more: u32,
}

#[cfg(windows)]
type GetState = unsafe extern "system" fn(u32, *mut State) -> u32;

#[cfg(windows)]
fn get_state() -> Option<GetState> {
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW};
    let name: Vec<u16> = "xinput1_4.dll\0".encode_utf16().collect();
    // SAFETY: the name ends with a zero. An ordinal goes in place of the pointer to a
    // name, which is then not read. The library is never unloaded, so the function stays,
    // and its arguments are those of `XInputGetState`.
    unsafe {
        let library = LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if library.is_null() {
            return None;
        }
        let function = GetProcAddress(library, std::ptr::without_provenance(100))?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, GetState>(function))
    }
}
