//! The functions and variables that programs import from the kernel, by their
//! number. Names and numbers are listed by the Xenia project
//! (`xboxkrnl_table.inc`).
//!
//! What is not in these tables stops the machine and says which function was
//! asked for. Nothing pretends to work.

mod camera;
mod crypt;
mod drivers;
mod errors;
mod hardware;
mod hash;
mod input;
mod memory;
mod network;
mod nt;
mod objects;
mod packed;
mod plain;
mod programs;
mod short;
mod signatures;
mod sound;
mod text;
mod threads;
mod video;
mod volumes;

use std::collections::HashMap;

pub(crate) use crypt::rot_sum_sha;
pub(crate) use drivers::{Reply, Request, asked, served};
pub(crate) use errors::Scopes;
pub(crate) use hardware::{Devices, controller_turn, device_interrupt, forget_title};
pub(crate) use input::turn as input_turn;
pub(crate) use nt::take_message;
pub(crate) use short::place as place_short;
pub(crate) use short::posted::{handle, waits};
pub(crate) use sound::{ask_for_sound, tell_listeners, turn as sound_turn};
#[cfg(test)]
pub(crate) use threads::new_section;
pub(crate) use video::{keep_picture, picture_over, start_display, title_leaves_screen, told_of_mode};

use crate::kernel::{Call, Kernel};
use crate::objects::types;

pub(crate) type Table = &'static [(u32, &'static str, Call)];

pub(crate) fn all() -> HashMap<u32, (&'static str, Call)> {
    let tables: [Table; 20] = [
        camera::TABLE,
        crypt::TABLE,
        drivers::TABLE,
        errors::TABLE,
        hardware::TABLE,
        hash::TABLE,
        input::TABLE,
        memory::TABLE,
        network::TABLE,
        nt::TABLE,
        objects::TABLE,
        packed::TABLE,
        plain::TABLE,
        programs::TABLE,
        signatures::TABLE,
        sound::TABLE,
        text::TABLE,
        threads::TABLE,
        video::TABLE,
        volumes::TABLE,
    ];
    tables.into_iter().flatten().map(|&(ordinal, name, call)| (ordinal, (name, call))).collect()
}

/// The region of games that the console plays.
pub const NORTH_AMERICA: u16 = 0xFF;

const GAME_REGION: u32 = 0x0C;
const DEBUG_MONITOR: u32 = 0x59;
pub const TIME_STAMPS: u32 = 0xAD;
const HARDWARE_INFO: u32 = 0x156;
const BASE_VERSION: u32 = 0x157;
const VERSION: u32 = 0x158;
pub const TITLE_HANDLE: u32 = 0x193;
const COMMAND_LINE: u32 = 0x1AE;
pub const DEVICE: u32 = 0x1BE;
pub const XAM_DEVICE: u32 = 0x1BF;
const GPU_CLOCK: u32 = 0x1C0;
const CALIBRATION_LOCK: u32 = 0x1C1;
const CERTIFICATE_MONITOR: u32 = 0x266;
const USB_LISTED: u32 = 0x2DB;
const DEVICE_ERROR: u32 = 0x2DC;
const USB_DRIVER_NEEDED: u32 = 0x2F1;

const TYPE: u32 = 0x1C;
const EVENT: u32 = 0x10;

/// Variables with their sizes.
pub const VARIABLES: &[(u32, &str, u32)] = &[
    (GAME_REGION, "ExConsoleGameRegion", 4),
    (types::EVENT, "ExEventObjectType", TYPE),
    (types::MUTANT, "ExMutantObjectType", TYPE),
    (types::SEMAPHORE, "ExSemaphoreObjectType", TYPE),
    (types::THREAD, "ExThreadObjectType", TYPE),
    (types::TIMER, "ExTimerObjectType", TYPE),
    (types::COMPLETION, "IoCompletionObjectType", TYPE),
    (types::DEVICE, "IoDeviceObjectType", TYPE),
    (types::FILE, "IoFileObjectType", TYPE),
    (types::DIRECTORY, "ObDirectoryObjectType", TYPE),
    (types::LINK, "ObSymbolicLinkObjectType", TYPE),
    (DEBUG_MONITOR, "KeDebugMonitorData", 4),
    (TIME_STAMPS, "KeTimeStampBundle", 0x18),
    (HARDWARE_INFO, "XboxHardwareInfo", 0x10),
    (BASE_VERSION, "XboxKrnlBaseVersion", 8),
    (VERSION, "XboxKrnlVersion", 8),
    (TITLE_HANDLE, "XexExecutableModuleHandle", 4),
    (COMMAND_LINE, "ExLoadedCommandLine", 0x400),
    (DEVICE, "VdGlobalDevice", 4),
    (XAM_DEVICE, "VdGlobalXamDevice", 4),
    (GPU_CLOCK, "VdGpuClockInMHz", 4),
    (CALIBRATION_LOCK, "VdHSIOCalibrationLock", 0x1C),
    (CERTIFICATE_MONITOR, "KeCertMonitorData", 4),
    (USB_LISTED, "UsbdBootEnumerationDoneEvent", EVENT),
    (DEVICE_ERROR, "StfsDeviceErrorEvent", EVENT),
    (USB_DRIVER_NEEDED, "UsbdDriverLoadRequiredEvent", EVENT),
];

/// Say that the console has a hard drive. The system does not look for one
/// without this (the flag is from the Xenia project).
pub(crate) fn has_hard_drive(k: &mut Kernel) {
    const HARD_DRIVE: u32 = 0x20;
    let at = k.variable(HARDWARE_INFO);
    let flags = k.r32(at);
    k.w32(at, flags | HARD_DRIVE);
}

pub(crate) fn set_variables(k: &mut Kernel) {
    use crate::threads::kind;
    k.start_types();
    k.start_files();
    let set = |k: &mut Kernel, ordinal: u32, words: &[u32]| {
        let at = k.variable(ordinal);
        k.words(at, words);
    };
    // 16 bits, then nothing (observed).
    set(k, GAME_REGION, &[(NORTH_AMERICA as u32) << 16]);
    // Flags with the kind of board in the second digit, six processors, and that
    // the update is in the first of two places: xam then loads files that end
    // in 1 (observed).
    set(k, HARDWARE_INFO, &[0x0000_0283, 0x0600_0000, 0, 0x0000_1000]);
    set(k, GPU_CLOCK, &[500]);
    // That of the update, in four halves.
    let v = k.update.version;
    let version = [v >> 12 & 0xF_0000 | v >> 24 & 0xF, (v >> 8 & 0xFFFF) << 16 | v & 0xFF];
    set(k, VERSION, &version);
    set(k, BASE_VERSION, &version);
    // Everything on USB is known from the start, and more than one thread waits
    // to hear that.
    for (ordinal, kind, state) in
        [(USB_LISTED, kind::EVENT, 1), (DEVICE_ERROR, kind::AUTO_EVENT, 0), (USB_DRIVER_NEEDED, kind::AUTO_EVENT, 0)]
    {
        let at = k.variable(ordinal);
        k.dispatcher(at, kind, state);
    }
    let lock = k.variable(CALIBRATION_LOCK);
    threads::new_section(k, lock, 0);
    k.show_time();
}
