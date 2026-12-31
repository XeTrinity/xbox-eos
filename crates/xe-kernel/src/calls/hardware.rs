//! The devices of the console, and settings kept in it.
//!
//! There is no kernel driver yet for most of them. Calls that only say whom to
//! tell when something happens keep that, and nothing ever happens.

use std::collections::{BTreeMap, VecDeque};

use xe_machine::iic::prio;
use xe_machine::smc::{RX_DATA, RX_STATUS, TX_DATA, TX_STATUS};

use super::Table;
use super::video::{HDMI_SIZE, USUAL_SIZE};
use crate::after::After;
use crate::kernel::{Kernel, Out, status};
use crate::objects::Body;
use crate::plugs::LISTENER;
use crate::region::Region;

const ON_CONTROLLER: u32 = 0x27;
const ON_POWER_DOWN: u32 = 0x2BD;
/// Written to a status register of the system controller to begin a message.
const OPEN: u32 = 4;

/// A restart into the mode in which a console downloads while it seems off.
const LOW_POWER: [u8; 3] = [0x04, 0x33, 0];

/// The settings that a user makes.
const USER: u16 = 3;

/// The Windows error for a device that is not connected.
const NO_DEVICE: u32 = 1167;

/// What the calls about devices keep between them.
#[derive(Default)]
pub(crate) struct Devices {
    /// Slots for threads' values that are taken, and those the title took.
    pub tls_used: u64,
    pub title_tls: u64,
    /// Functions to call when something happens, by the call that named them.
    pub listeners: BTreeMap<u32, u32>,
    /// Settings of the console that a program has changed, by category and
    /// number.
    settings: BTreeMap<(u16, u16), Vec<u8>>,
    /// Whether one is not kept yet.
    pub unkept: bool,
    /// What the system controller said that was no answer.
    unasked: VecDeque<[u8; 16]>,
    /// By their handles.
    pub unpackers: BTreeMap<u32, crate::lzx::Unpacker>,
    /// Keys and flags that programs keep themselves, by number.
    pub keys: BTreeMap<u32, Vec<u8>>,
    pub flags: BTreeMap<u32, u32>,
    pub input: super::input::Input,
    pub sound: super::sound::Sound,
    pub video: super::video::Video,
}

xe_state::state!(Devices {
    tls_used, title_tls, listeners, settings, unasked, unpackers, keys, flags, input, sound, video,
} skip { unkept });

pub(super) const TABLE: Table = &[
    (0x10, "ExGetXConfigSetting", |k, a| {
        // (category, setting, out, room, size)
        let id = (a[0] as u16, a[1] as u16);
        let value = k.devices.settings.get(&id).cloned().unwrap_or_else(|| setting(k.region, id, a[3] as u16 as usize));
        if a[2] != 0 && value.len() > a[3] as u16 as usize {
            return status::BUFFER_TOO_SMALL.into();
        }
        if a[4] != 0 {
            k.w16(a[4], value.len() as u16);
        }
        if a[2] != 0 {
            k.write(a[2], &value);
        }
        status::SUCCESS.into()
    }),
    (0x18, "ExSetXConfigSetting", |k, a| {
        let value = k.bytes(a[2], a[3] as u16 as usize);
        set(k, (a[0] as u16, a[1] as u16), value);
        status::SUCCESS.into()
    }),
    (0x2BC, "ExReadModifyWriteXConfigSettingUlong", |k, a| {
        // (category, setting, bits to keep, bits to set)
        let id = (a[0] as u16, a[1] as u16);
        let old = k.devices.settings.get(&id).cloned().unwrap_or_else(|| setting(k.region, id, 4));
        let Some(old) = old.first_chunk() else { return status::INVALID_PARAMETER.into() };
        let new = u32::from_be_bytes(*old) & a[2] | a[3];
        set(k, id, new.to_be_bytes().to_vec());
        status::SUCCESS.into()
    }),
    (0x15, "ExRegisterTitleTerminateNotification", |k, a| {
        k.set_notice(a[0], a[1] != 0);
        Out::Nothing
    }),
    (0x1A, "ExTerminateTitleProcess", |k, _| {
        k.end_title();
        Out::Nothing
    }),
    (0x28, "HalReturnToFirmware", |k, a| {
        // What dashboard 17559 tells the system controller (observed).
        let what = match a[0] {
            0 | 7 => [0x01, 0, 0],
            4 => [0x01, 0x32, 0x64],
            1..=3 | 9 | 10 => [0x04, 0x30, 0x64],
            5 | 6 | 8 => LOW_POWER,
            way => return Out::Stop(format!("nothing is known about way {way}")),
        };
        set_power(k, what);
        // It never returns.
        k.suspend(k.cpus[k.here()].thread);
        Out::Nothing
    }),
    (0x2A8, "HalPowerDownToBackgroundMode", |k, _| {
        set_power(k, LOW_POWER);
        if let Some(&call) = k.devices.listeners.get(&ON_POWER_DOWN) {
            k.defer(call, &[], true, After::Nothing);
        }
        true.into()
    }),
    (0x26C, "HalGetPowerUpCause", |k, a| {
        const WHY: u8 = 0x01;
        let mut message = [0; 16];
        message[0] = WHY;
        let cause = ask_controller(k, message)[1];
        k.write(a[0], &[cause, 0, 0, 0]);
        Out::Nothing
    }),
    (0x29, "HalSendSMCMessage", |k, a| {
        let mut message = [0; 16];
        k.read(a[0], &mut message);
        let reply = ask_controller(k, message);
        if a[1] != 0 {
            k.write(a[1], &reply);
        }
        Out::Nothing
    }),
    (0x24, "HalOpenCloseODDTray", |k, a| {
        use xe_machine::tray::state::{CLOSED, OPEN};
        const MOVE_TRAY: u8 = 0x8B;
        let mut message = [0; 16];
        message[..2].copy_from_slice(&[MOVE_TRAY, if a[0] != 0 { OPEN } else { CLOSED }]);
        ask_controller(k, message);
        status::SUCCESS.into()
    }),
    (ON_CONTROLLER, "HalRegisterSMCNotification", |k, a| listen(k, ON_CONTROLLER, a[0])),
    (0x291, "HalRegisterHdDvdRomNotification", |k, a| listen(k, 0x291, a[0])),
    (0x2A5, "HalRegisterBackgroundModeTransitionCallback", |k, a| listen(k, 0x2A5, a[0])),
    (ON_POWER_DOWN, "HalRegisterXamPowerDownCallback", |k, a| listen(k, ON_POWER_DOWN, a[0])),
    (0x27D, "HalRegisterPowerDownCallback", |k, a| listen(k, 0x27D, a[0])),
    (LISTENER, "DrvSetContentStorageCallback", |k, a| listen(k, LISTENER, a[0])),
    (0x28F, "DrvSetDeviceConfigChangeCallback", |k, a| listen(k, 0x28F, a[0])),
    (0x328, "DrvSetMicArrayStartCallback", |k, a| listen(k, 0x328, a[0])),
    (0x35B, "DrvSetAudioLatencyCallback", |k, a| listen(k, 0x35B, a[0])),
    (0x374, "UsbdNatalHubRegisterNotificationCallback", |k, a| listen(k, 0x374, a[0])),
    (0x210, "DrvGetContentStorageNotification", |k, a| k.next_drive(a[0]).into()),
    (0x317, "HalGetNotedArgonErrors", |_, _| 0.into()),
    // Whether the power was lost: xam then does not start the dashboard
    // (observed).
    (0x2BA, "HalFinalizePowerLossRecovery", |_, _| 0.into()),
    (0x2A9, "HalNotifyAddRemoveBackgroundTask", |_, _| Out::Nothing),
    (0x4B, "IoSynchronousDeviceIoControlRequest", |k, a| {
        // (what to do, device, data, its size, out, room, out: how much)
        const CALL_FOR_PACKAGE: u32 = 0x9_2000;
        if a[0] == CALL_FOR_PACKAGE && k.with_package(a[1], |_, _| Ok(())).is_ok() {
            // {function, its argument}: it writes a package's descriptor back
            // (observed), as `StfsControlDevice` tells.
            let (function, argument) = (k.r32(a[2]), k.r32(a[2] + 4));
            k.call(function, &[argument], After::Nothing);
            return status::SUCCESS.into();
        }
        let answer = match k.objects.get(&a[1]).map(|o| &o.body) {
            Some(&Body::Absent(status)) => return status.into(),
            Some(Body::DiscDrive) => ask_drive(k, a[0]),
            Some(&Body::Part(part)) => super::volumes::ask_part(k, part, a[0]),
            _ => None,
        };
        match answer {
            Some(Ok(answer)) => {
                let part = &answer[..answer.len().min(a[5] as usize)];
                k.write(a[4], part);
                k.w32_opt(a[6], part.len() as u32);
                status::SUCCESS.into()
            }
            Some(Err(e)) => e.into(),
            None => Out::Stop("this device cannot do that yet".into()),
        }
    }),
    // No music player, camera or other extra is plugged in. The results are
    // those of a console without them.
    (0x214, "MtpdGetCurrentDevices", |k, a| {
        k.w32(a[2], 0);
        status::SUCCESS.into()
    }),
    (0x2F2, "UsbdGetRequiredDrivers", |_, _| 0.into()),
    (0x373, "UsbdGetNatalHardwareVersion", |_, _| status::SUCCESS.into()),
    (0x30D, "PsCamDeviceRequest", |_, _| status::SUCCESS.into()),
    (0x30E, "McaDeviceRequest", |_, _| status::SUCCESS.into()),
    // A microphone and a remote control: {what to do: u16, user: u16, ...}.
    // The first thing asks for the state, which goes behind that.
    (0x2B1, "MicDeviceRequest", |k, a| match k.r16(a[0]) {
        0 => state_of_none(k, a[0]),
        0x20 => status::INVALID_DEVICE_REQUEST.into(),
        what => Out::Stop(format!("a microphone cannot be asked for {what:#x} yet")),
    }),
    (0x2E1, "RmcDeviceRequest", |k, a| match k.r16(a[0]) {
        0 => state_of_none(k, a[0]),
        1..=6 => status::DEVICE_NOT_CONNECTED.into(),
        what => Out::Stop(format!("a remote control cannot be asked for {what:#x} yet")),
    }),
    (0x30F, "DetroitDeviceRequest", |k, a| {
        k.w32(a[0] + 0xC, status::UNSUCCESSFUL);
        status::SUCCESS.into()
    }),
    (0x2C7, "SataCdRomRecordReset", |k, a| {
        // The four counts xam adds to its own (observed).
        k.fill(a[0] + 0x2C, 4 * 4, 0);
        status::SUCCESS.into()
    }),
    // Code that can be added to the hypervisor. None is (the answer was
    // observed).
    (0x30C, "ExExpansionCall", |_, _| status::NOT_IMPLEMENTED.into()),
    // Pages that keep what was read from a drive: (kind, how many).
    (0x20, "FscGetCacheElementCount", |k, _| (k.pages.most as u32).into()),
    (0x21, "FscSetCacheElementCount", |k, a| {
        // The dashboard has 256.
        const MOST: u32 = 0x1_0000;
        k.pages.most = a[1].min(MOST) as usize;
        status::SUCCESS.into()
    }),
    (0x239, "ExIsBetaFeatureEnabled", |_, _| false.into()),
    (0x42, "ExSetBetaFeaturesEnabled", |_, _| status::ACCESS_DENIED.into()),
    (0x222, "XUsbcamCreate", |_, _| NO_DEVICE.into()),
    (0x223, "XUsbcamDestroy", |_, _| Out::Nothing),
    (0x21D, "XUsbcamGetState", |_, _| 0.into()),
    // What a crash report would hold: nobody crashes here.
    (0x33C, "DumpRegisterDedicatedDataBlock", |_, a| a[0].into()),
    (0x05, "DumpGetRawDumpInfo", |_, _| 0.into()),
    // Event tracing, which nobody listens to.
    (0x334, "EtxProducerRegister", |_, _| status::SUCCESS.into()),
    (0x335, "EtxProducerUnregister", |_, _| status::SUCCESS.into()),
    (0x332, "EtxProducerLog", |_, _| status::SUCCESS.into()),
    (0x330, "EtxConsumerRegister", |_, _| status::SUCCESS.into()),
    (0x32E, "EtxConsumerEnableEventType", |_, _| status::SUCCESS.into()),
    (0x32F, "EtxConsumerProcessLogs", |_, _| status::SUCCESS.into()),
    (0x336, "EtxConsumerFlushBuffers", |_, _| status::SUCCESS.into()),
];

impl Kernel {
    /// The settings of the console that programs have changed, to keep them
    /// until it is on again: for each its category, its number and its size,
    /// 16 bits each, and its value. None if they are as they were the last
    /// time.
    pub fn new_settings(&mut self) -> Option<Vec<u8>> {
        let one = |((category, number), value): (&(u16, u16), &Vec<u8>)| {
            let head = [*category, *number, value.len() as u16].map(u16::to_be_bytes);
            [head.as_flattened(), value].concat()
        };
        std::mem::take(&mut self.devices.unkept).then(|| self.devices.settings.iter().flat_map(one).collect())
    }

    /// Whether someone went through the first setup, which leaves this (observed).
    pub(crate) fn is_set_up(&self) -> bool {
        const FLAGS: u16 = 12;
        const DONE: u32 = 0x40;
        user_setting(self, FLAGS).is_some_and(|flags| flags & DONE != 0)
    }

    /// Start with settings that were kept. What is damaged is left out.
    pub fn use_settings(&mut self, mut kept: &[u8]) {
        while let Some((head, rest)) = kept.split_first_chunk::<6>() {
            let [category, number, size] = [0, 2, 4].map(|i| u16::from_be_bytes([head[i], head[i + 1]]));
            let Some((value, rest)) = rest.split_at_checked(size as usize) else { return };
            self.devices.settings.insert((category, number), value.to_vec());
            kept = rest;
        }
    }
}

fn set(k: &mut Kernel, id: (u16, u16), value: Vec<u8>) {
    if k.devices.settings.get(&id) != Some(&value) {
        k.devices.settings.insert(id, value);
        k.devices.unkept = true;
    }
}

/// Answer what an accessory that is not there is doing: nothing (observed).
fn state_of_none(k: &mut Kernel, request: u32) -> Out {
    const USERS: u16 = 4;
    if k.r16(request + 2) >= USERS {
        return status::INVALID_PARAMETER.into();
    }
    k.w32(request + 4, 0);
    status::SUCCESS.into()
}

/// Let go of what the title had of the devices.
pub(crate) fn forget_title(k: &mut Kernel) {
    k.devices.tls_used &= !std::mem::take(&mut k.devices.title_tls);
    super::sound::forget_title(k);
}

/// Remember whom to tell about something.
pub(super) fn listen(k: &mut Kernel, what: u32, who: u32) -> Out {
    k.devices.listeners.insert(what, who);
    Out::Nothing
}

/// A setting of the console as it is before anyone has set it up: 0, except
/// for these. The numbers are listed by the Xenia project
/// (`xboxkrnl_xconfig.cc`).
fn setting(region: Region, id: (u16, u16), size: usize) -> Vec<u8> {
    const FACTORY: u16 = 2;
    const TV_REGION: u16 = 2;
    const GAME_REGION: u16 = 3;
    const DVD_REGION: u16 = 4;
    match id {
        (FACTORY, TV_REGION) => region.television.to_be_bytes().to_vec(),
        (FACTORY, GAME_REGION) => region.games.to_be_bytes().to_vec(),
        (FACTORY, DVD_REGION) => region.dvd.to_be_bytes().to_vec(),
        (USER, HDMI_SIZE) => USUAL_SIZE.to_be_bytes().to_vec(),
        _ => vec![0; size],
    }
}

/// A user's setting of 32 bits, if there is one.
pub(super) fn user_setting(k: &Kernel, id: u16) -> Option<u32> {
    k.devices.settings.get(&(USER, id))?.as_slice().try_into().ok().map(u32::from_be_bytes)
}

/// What the disc drive can be asked for.
mod drive {
    pub const IS_READY: u32 = 0x2_4800;
    pub const KIND: u32 = 0x2_40CC;
    /// How the game on a disc is laid out.
    pub const LAYOUT: u32 = 0x2_4090;
    /// Asked before a game is installed. What the answer means is not known.
    pub const FORMAT: u32 = 0x2_40A8;
    /// Sent without data after a title asked for another disc. xam goes on with
    /// the disc only if the drive accepts this.
    pub const ACCEPT: u32 = 0x2_4080;
    /// Before a title starts, xam sets something with each of these. What for
    /// is not known; it makes no difference to what can be read.
    pub const SET: [u32; 3] = [0x2_4084, 0x2_40C4, 0x2_40D0];
    /// Sent without data when the disc may turn at its normal speed, and when
    /// a title asks for another disc. Nothing turns here.
    pub const SPIN: [u32; 2] = [0x2_4094, 0x2_4098];
    /// Sent with a 1 when an installed game starts: the drive forgets what kind
    /// of disc is in it.
    pub const FORGET: u32 = 0x2_40E0;
    /// Why the last command failed, as SCSI's REQUEST SENSE tells it. The
    /// dashboard asks when it finds no disc.
    pub const SENSE: u32 = 0x2_40E4;
}

/// Ask the disc drive for something. None if it is not known what that is.
pub(super) fn ask_drive(k: &mut Kernel, what: u32) -> Option<Result<Vec<u8>, u32>> {
    // For a disc of the second generation and one of the third.
    const KINDS: [u32; 2] = [3, 4];
    // The same for all of twelve discs of both.
    const FORMAT: [u32; 4] = [2, 2, 4, 0];
    // A command that the drive does not know, which is what a console answers
    // with and without a disc. The dashboard looks for one that is scratched.
    const SENSE: [u8; 18] = [0x70, 0, 5, 0, 0, 0, 0, 10, 0, 0, 0, 0, 0x24, 0, 0, 0, 0, 0];
    let game = k.disc_game().map(|g| g.sector);
    let disc = k.disc();
    // Only of a disc that the drive has checked.
    let third = disc.as_ref().ok().filter(|d| d.checked).map(|d| d.volume.as_ref().is_some_and(|v| v.third_generation()));
    let answer = match what {
        drive::IS_READY => disc.map(|_| Vec::new()),
        what if what == drive::SPIN[0] => disc.map(|_| Vec::new()),
        what if drive::SET.contains(&what) || drive::SPIN.contains(&what) => Ok(Vec::new()),
        drive::KIND => Ok(third.map_or(0, |third| KINDS[third as usize]).to_be_bytes().to_vec()),
        drive::FORMAT => Ok(FORMAT.map(u32::to_be_bytes).concat()),
        drive::SENSE => Ok(SENSE.to_vec()),
        drive::LAYOUT => third.zip(game).map(|(third, sector)| layout(&sector, third)).ok_or(status::NOT_CHECKED),
        drive::ACCEPT => disc.and_then(|d| {
            d.checked = game.is_some();
            game.map(|_| Vec::new()).ok_or(status::UNRECOGNIZED_VOLUME)
        }),
        drive::FORGET => {
            disc.into_iter().for_each(|d| d.checked = false);
            Ok(Vec::new())
        }
        _ => Err(disc.err()?),
    };
    Some(answer)
}

/// {block of the tables of hashes, two words, blocks in the first layer and in
/// the second, hash of the first table}, from a disc's security sector.
/// Observed with twelve discs. The first of the two words tells the generations
/// apart. The other differs a little each time the console is turned on, and
/// what it means is not known.
fn layout(sector: &[u8], third: bool) -> Vec<u8> {
    const VARIES: u32 = 0x1EC;
    let word = |at: usize| u32::from_be_bytes(*sector[at..].first_chunk().unwrap());
    let layer = word(12).wrapping_sub(word(4)).wrapping_add(1);
    let (kind, less) = if third { (0x5_0000, 0x1000) } else { (0x1_0000, 0) };
    let words = [word(0x100), kind, VARIES, layer, layer.wrapping_sub(less)];
    [words.map(u32::to_be_bytes).as_flattened(), &sector[0x108..0x11C]].concat()
}

/// Tell xam what the system controller has to say by itself, like that the tray
/// moves.
pub(crate) fn controller_turn(k: &mut Kernel) {
    const EVENT: u8 = 0x83;
    while let Some(message) = next_message(k) {
        k.devices.unasked.push_back(message);
    }
    let Some(&listener) = k.devices.listeners.get(&ON_CONTROLLER) else { return };
    while let Some(message) = k.devices.unasked.pop_front() {
        if message[0] != EVENT {
            continue;
        }
        let Some(at) = k.pool(16) else { return };
        k.write(at, &message);
        let call = k.r32(listener);
        k.defer(call, &[listener, at], true, After::Free(at));
    }
}

/// The next message from the system controller.
fn next_message(k: &mut Kernel) -> Option<[u8; 16]> {
    let smc = &mut k.machine.soc.smc;
    if smc.read32(RX_STATUS) & OPEN == 0 {
        return None;
    }
    smc.write32(RX_STATUS, OPEN);
    let next: [[u8; 4]; 4] = std::array::from_fn(|_| smc.read32(RX_DATA).to_be_bytes());
    smc.write32(RX_STATUS, 0);
    next.as_flattened().first_chunk().copied()
}

/// Have the system controller carry out a command, and return its answer.
fn ask_controller(k: &mut Kernel, message: [u8; 16]) -> [u8; 16] {
    let smc = &mut k.machine.soc.smc;
    smc.write32(TX_STATUS, OPEN);
    message.as_chunks::<4>().0.iter().for_each(|w| smc.write32(TX_DATA, u32::from_be_bytes(*w)));
    smc.write32(TX_STATUS, 0);
    let mut reply = [0; 16];
    // Those without an answer leave none.
    while let Some(next) = next_message(k) {
        if next[0] == message[0] {
            reply = next;
        } else {
            k.devices.unasked.push_back(next);
        }
    }
    reply
}

fn set_power(k: &mut Kernel, what: [u8; 3]) {
    const POWER: u8 = 0x82;
    let mut message = [0; 16];
    message[0] = POWER;
    message[1..4].copy_from_slice(&what);
    ask_controller(k, message);
}

/// An interrupt that is not the clock's.
pub(crate) fn device_interrupt(k: &mut Kernel, priority: u8) {
    match priority {
        prio::AUDIO => super::sound::interrupt(k),
        prio::DISPLAY => super::video::displayed(k),
        prio::GPU_CP => super::video::commanded(k),
        _ => k.halt_with(format!("no driver for the interrupt of {}", prio::name(priority))),
    }
}
