//! The picture: the graphics processor's command ring and the display.
//!
//! Programs put their commands into the ring themselves. The kernel only sets
//! the ring up, puts a finished picture on the display and passes interrupts
//! on. The arguments of these calls are described by the Xenia project
//! (`xboxkrnl_video.cc`); what they leave in memory was observed.

use std::collections::VecDeque;

use xe_cpu::Bus;
use xe_machine::display::{INT_MASK, V_BLANK, V_TOTAL, VBLANK_ACK, VLINE_ACK, VLINE_POS};
use xe_machine::gpu::{self, op, reg};

use super::Table;
use super::hardware::user_setting;
use super::short::posted;
use crate::after::After;
use crate::kernel::{Args, Kernel, Out, status};
use crate::memory::{PAGE, physical_of, protect, view_of};

/// Pictures a second, as programs are told when they list [`MODES`].
const RATE: f32 = 60_000.0 / 1001.0;
/// Takes back a reason why the display interrupted.
const SEEN: u32 = 0x10;

/// Dwords that programs leave for [`swap`] among their commands.
const SWAP: usize = 64;
/// Reasons for a program's interrupt function to be called.
const BLANK: u32 = 0;
const COMMAND: u32 = 1;
/// What xam is told when there is a new picture (observed).
const NEW_PICTURE: u32 = 8;
const XAM_LISTENER: u32 = 0x1CE;

#[derive(Default)]
pub(crate) struct Video {
    /// A program's function for interrupts, and its argument.
    call: u32,
    argument: u32,
    /// Whether it is the system's.
    system: bool,
    /// The number of the last picture. They go up in twos (observed).
    picture: u32,
    /// What xam draws over the title's picture, such as the guide: the current
    /// one and those for the next pictures.
    system_picture: Option<SystemPicture>,
    system_pictures: VecDeque<SystemPicture>,
    /// The picture on the display.
    shown: Shown,
    /// Where there is room to keep the last picture of a title that ends, and
    /// how much.
    kept: Option<(u32, u32)>,
    /// Room for what xam is told.
    message: u32,
    /// What programs have set of the signal, by [`OPTIONS`].
    options: [u32; OPTIONS.len()],
    /// The mode in [`MODES`] that a program wants instead of the one in the
    /// settings, and the one that is on the display.
    asked: Option<u32>,
    sent: Option<u32>,
}

xe_state::state!(Video { call, argument, system, picture, system_picture, system_pictures, shown, kept, message, options, asked, sent });

/// Settings of the signal by number, with the bits that are kept of each. The
/// kernel has no others (observed).
const OPTIONS: [(u32, u32); 3] = [(1, u32::MAX), (3, 1), (5, 1)];

/// A size and timing of the signal.
struct Mode {
    width: u32,
    height: u32,
    number: u32,
    /// Whether it is the one with shorter pauses of the two that have this size.
    short: bool,
    /// Pictures a second, as a float.
    rate: u32,
    /// Lines with the dark ones, the first one shown, and the first dark one
    /// after those.
    lines: [u32; 3],
    /// The line shown when processors are reserved for the system.
    reserve: u32,
}

/// The pictures that a console can send over HDMI to a screen that does not
/// describe itself (observed). The timing was observed over VGA, where the real
/// kernel has the same sizes.
#[rustfmt::skip]
const MODES: [Mode; 15] = [
    mode(848, 480, 0x21, false, 0x4270_0070, [517, 31, 511], 452),
    mode(1024, 768, 0x40, false, 0x426F_E665, [806, 35, 803], 722),
    mode(1280, 768, 0x4F, false, 0x4270_0BB6, [798, 27, 795], 722),
    mode(1280, 768, 0x44, true, 0x426F_D712, [790, 19, 787], 722),
    mode(1280, 1024, 0x6B, false, 0x4270_1437, [1066, 41, 1065], 962),
    mode(1360, 768, 0x55, false, 0x426F_D4B8, [795, 24, 792], 722),
    mode(1280, 720, 0x4A, false, 0x426F_C29F, [750, 25, 745], 676),
    mode(1280, 720, 0x4A, true, 0x426F_C29F, [750, 25, 745], 676),
    mode(1440, 900, 0x6A, false, 0x426F_CF2F, [934, 31, 931], 846),
    mode(1440, 900, 0x58, true, 0x4270_1096, [926, 23, 923], 846),
    mode(1680, 1050, 0x92, false, 0x426F_D127, [1089, 36, 1086], 986),
    mode(1680, 1050, 0x77, true, 0x426F_DCAE, [1080, 27, 1077], 986),
    mode(1920, 1080, 0x8A, false, 0x426F_E89A, [1111, 28, 1108], 1016),
    mode(1920, 1080, 0x94, true, 0x4270_0000, [1125, 41, 1121], 1016),
    mode(640, 480, 0x19, false, 0x426F_E186, [525, 35, 515], 452),
];
/// 720p in [`MODES`], for a console without a setting.
const USUAL: usize = 6;

const fn mode(width: u32, height: u32, number: u32, short: bool, rate: u32, lines: [u32; 3], reserve: u32) -> Mode {
    Mode { width, height, number, short, rate, lines, reserve }
}

impl Mode {
    /// The size programs draw. The screen makes more of it for two (observed).
    fn picture(&self) -> [u32; 2] {
        match self.height {
            900 | 1050 => [1280, 720],
            _ => [self.width, self.height],
        }
    }

    fn wide(&self) -> bool {
        !matches!((self.width, self.height), (640, 480) | (1024, 768) | (1280, 1024))
    }

    fn high_definition(&self) -> bool {
        self.height >= 720
    }
}

/// The size of the picture over HDMI, among a user's settings.
pub(super) const HDMI_SIZE: u16 = 0x13;
/// Its value for [`USUAL`]: width and height.
pub(super) const USUAL_SIZE: u32 = MODES[USUAL].width << 16 | MODES[USUAL].height;

/// Whether the picture is wide: some sizes are, and with others the user can say
/// that the screen is, among whose settings that is (observed).
fn wide(k: &Kernel) -> bool {
    const VIDEO: u16 = 0xA;
    const WIDE: u32 = 0x1_0000;
    wanted(k).wide() || user_setting(k, VIDEO).unwrap_or(0) & WIDE != 0
}

/// How the screen is connected, for programs that ask about it.
const OVER_HDMI: u32 = 2;

#[derive(Clone, Copy, Default)]
struct Shown {
    /// Its physical address, and pixels from one line to the next.
    at: u32,
    pitch: u32,
    width: u32,
    height: u32,
    format: u32,
}

xe_state::state!(Shown { at, pitch, width, height, format });

/// xam's drawing for one picture, or all 0 if it has none. It starts with the
/// physical address of its commands, their number, the address and format of
/// the picture they make, 0, and its width and height (observed). Commands
/// that make no picture have only the first two. The rest is passed on.
#[derive(Clone, Copy)]
struct SystemPicture([u32; 37]);

impl Default for SystemPicture {
    fn default() -> Self {
        SystemPicture([0; 37])
    }
}

impl xe_state::State for SystemPicture {
    fn save(&self, w: &mut dyn std::io::Write) -> std::io::Result<()> {
        self.0.save(w)
    }
    fn load(&mut self, r: &mut dyn std::io::Read) -> std::io::Result<()> {
        self.0.load(r)
    }
}

pub(super) const TABLE: Table = &[
    // The link to the graphics processor's own memory cannot lose its timing.
    (0x26A, "VdRetrainEDRAMWorker", |_, _| Out::Nothing),
    (0x269, "VdRetrainEDRAM", |_, _| 0.into()),
    (0x1C6, "VdIsHSIOTrainingSucceeded", |_, _| true.into()),
    (0x22, "HalGetCurrentAVPack", |_, _| {
        // The kind of cable, by the numbers of the Xenia project.
        const HDMI: u32 = 8;
        HDMI.into()
    }),
    // No animation plays while the console starts, so there is none to wait for
    // or to show a game's logo.
    (0x262, "AniBlockOnAnimation", |_, _| Out::Nothing),
    (0x263, "AniTerminateAnimation", |_, _| Out::Nothing),
    (0x265, "AniSetLogo", |_, _| Out::Nothing),
    (XAM_LISTENER, "VdRegisterXamGraphicsNotification", |k, a| {
        k.devices.listeners.insert(XAM_LISTENER, a[0]);
        Out::Nothing
    }),
    (0x1B1, "VdCallGraphicsNotificationRoutines", |k, a| {
        tell_xam(k, a[0], a[1]);
        Out::Nothing
    }),
    (0x1CA, "VdQueryVideoMode", |k, a| {
        put_mode(k, a[0], wanted(k).picture());
        Out::Nothing
    }),
    (0x2D2, "VdQueryRealVideoMode", |k, a| {
        let mode = wanted(k);
        put_mode(k, a[0], [mode.width, mode.height]);
        Out::Nothing
    }),
    (0x1C9, "VdQueryVideoFlags", |k, _| {
        let mode = wanted(k);
        (wide(k) as u32 | (mode.high_definition() as u32) << 1 | ((mode.height == 1080) as u32) << 2).into()
    }),
    // As observed for a screen without 3D. Games look for more bits before
    // they offer 3D.
    (0x365, "VdQueryVideoCapabilities", |_, _| 1.into()),
    (0x1BA, "VdGetCurrentDisplayInformation", |k, a| {
        k.words(a[0], &display_information(k));
        Out::Nothing
    }),
    (0x1B9, "VdGetCurrentDisplayGamma", |k, a| {
        // By its curve, not a table.
        const CURVE: u32 = 2;
        k.w32(a[0], CURVE);
        k.w32(a[1], 2.222_222_3_f32.to_bits());
        Out::Nothing
    }),
    (0x1D3, "VdSetDisplayMode", |k, _| {
        const NEW_MODE: u32 = 3;
        send_mode(k);
        tell_xam_words(k, NEW_MODE, &display_information(k));
        status::SUCCESS.into()
    }),
    (0x1D4, "VdSetDisplayModeOverride", |k, a| {
        // (width, height, pictures a second, whether to send all lines at once,
        // which of several), or zeros to go by the settings again
        const ALL_LINES: u32 = 2;
        let rate = f64::from_bits(k.machine.cpu().fpr[1]);
        let which = if a[4] == 0 { 0 } else { k.r8(a[4] + 0xC) as usize };
        let mut found = (0..MODES.len()).filter(|&i| (MODES[i].width, MODES[i].height) == (a[0], a[1]));
        let known = a[3] == ALL_LINES && (rate - 60.0).abs() < 1.0;
        k.devices.video.asked = found.nth(which).filter(|_| known).map(|i| i as u32);
        (k.devices.video.asked.is_some() || (a[0], a[1]) == (0, 0)).into()
    }),
    (0x1C2, "VdInitializeEngines", |k, _| {
        const TITLE_DRAWS: u32 = 4;
        k.then(After::StartDisplay);
        // xam draws between two titles and has to stop first.
        if !k.me().system {
            tell_xam(k, TITLE_DRAWS, 0);
        }
        true.into()
    }),
    (0x1DC, "VdShutdownEngines", |k, _| {
        stop(k);
        Out::Nothing
    }),
    (0x1B4, "VdEnableDisableClockGating", |_, _| 0.into()),
    (0x1D5, "VdSetGraphicsInterruptCallback", |k, a| {
        let system = k.me().system;
        let video = &mut k.devices.video;
        (video.call, video.argument, video.system) = (a[0], a[1], system);
        Out::Nothing
    }),
    (0x1C3, "VdInitializeRingBuffer", |k, a| {
        // (physical address, size in units of 8 bytes as a power of two)
        const MOVE_READER: u32 = 1 << 31;
        let size = a[1] & 0x3F;
        write(k, reg::CP_RB_BASE, a[0] & 0x1FFF_FFFF);
        write(k, reg::CP_RB_CNTL, size | MOVE_READER);
        write(k, reg::CP_RB_RPTR_WR, 0);
        write(k, reg::CP_RB_WPTR, 0);
        write(k, reg::CP_RB_CNTL, size);
        Out::Nothing
    }),
    (0x1B6, "VdEnableRingBufferRPtrWriteBack", |k, a| {
        write(k, reg::CP_RB_RPTR_ADDR, in_processor_order(a[0]));
        Out::Nothing
    }),
    // Each picture comes with the address again.
    (0x1D9, "VdSetSystemCommandBufferGpuIdentifierAddress", |_, _| Out::Nothing),
    (0x1BD, "VdGetSystemCommandBuffer", |k, a| {
        // (out: what the system draws, out: the number of the picture)
        let video = &mut k.devices.video;
        video.picture += 2;
        // A picture stays until there is a newer one, and commands without
        // one are for once.
        video.system_picture = video.system_pictures.pop_front().or(video.system_picture.filter(|s| s.0[2] != 0));
        let (system, number) = (video.system_picture.unwrap_or_default(), video.picture);
        k.words(a[0], &system.0);
        k.w32(a[1], number);
        post(k);
        0.into()
    }),
    (0x1D8, "VdSetSystemCommandBuffer", |k, a| {
        let system = std::array::from_fn(|i| k.r32(a[0] + 4 * i as u32));
        k.devices.video.system_pictures.push_back(SystemPicture(system));
        post(k);
        0.into()
    }),
    (0x1C5, "VdInitializeScalerCommandBuffer", |k, _| {
        // Commands to have the display show a picture in another size. It
        // takes any size here, so they do nothing.
        const NOTHING: u32 = 0x8000_0000;
        let (at, count) = (k.stack_arg(10), k.stack_arg(11));
        k.words(at, &vec![NOTHING; count.min(0x400) as usize]);
        count.into()
    }),
    (0x25B, "VdSwap", swap),
    (0x1C7, "VdPersistDisplay", |k, a| {
        // Keep the picture while the console restarts, which it does not.
        k.w32_opt(a[1], 0);
        0.into()
    }),
    // The screen does not describe itself.
    (0x26F, "VdReadEEDIDBlock", |_, _| status::UNSUCCESSFUL.into()),
    // How the signal carries its colours, which is always the same here.
    (0x379, "VdSetStudioRGBMode", |_, _| status::SUCCESS.into()),
    (0x369, "VdSet3dVideoFormat", |_, _| status::SUCCESS.into()),
    (0x367, "VdGet3dVideoFormat", |_, _| 0.into()),
    // Copy protection and subtitles, which this signal has not.
    (0x2D6, "VdSetCGMSState", |_, _| status::SUCCESS.into()),
    (0x2D7, "VdSetSCMSState", |_, _| status::SUCCESS.into()),
    (0x1B8, "VdGetClosedCaptionReadyStatus", |_, _| 0.into()),
    (0x1B3, "VdEnableClosedCaption", |_, _| status::SUCCESS.into()),
    (0x1D0, "VdSetCGMSOption", |_, _| status::SUCCESS.into()),
    (0x1D7, "VdSetMacrovisionOption", |_, _| status::SUCCESS.into()),
    (0x1DB, "VdSetWSSOption", |_, _| status::SUCCESS.into()),
    (0x1CF, "VdSendClosedCaptionData", |_, _| status::SUCCESS.into()),
    (0x2D9, "VdGetOption", |k, a| match OPTIONS.iter().position(|o| o.0 == a[0]) {
        Some(i) => {
            k.w32(a[1], k.devices.video.options[i]);
            status::SUCCESS.into()
        }
        None => Out::Stop("there is no such setting of the signal".into()),
    }),
    (0x2DA, "VdSetOption", |k, a| match OPTIONS.iter().position(|o| o.0 == a[0]) {
        Some(i) => {
            k.devices.video.options[i] = a[1] & OPTIONS[i].1;
            Out::Nothing
        }
        None => Out::Stop("there is no such setting of the signal".into()),
    }),
    (0x27E, "VdGetDisplayDiscoveryData", |k, a| {
        // The record begins with its size. A screen that does not describe
        // itself leaves only its connection (observed).
        const SIZE: u32 = 0x23;
        let known = k.r32(a[0]) == SIZE;
        if known {
            k.fill(a[0], SIZE, 0);
            k.w8(a[0] + 0x20, OVER_HDMI as u8);
        }
        known.into()
    }),
    (0x270, "VdEnumerateVideoModes", |k, a| {
        // (function, its argument)
        const SIZE: u32 = 0x16;
        let Some(at) = k.pool(SIZE) else { return status::NO_MEMORY.into() };
        next_mode(k, 0, at, [a[0], a[1]]);
        Out::Nothing
    }),
    // The model of the graphics processor (observed).
    (0x1BC, "VdGetGraphicsAsicID", |_, _| 0x11.into()),
    (0x272, "VdRegisterHDCPNotification", |_, _| Out::Nothing),
    (0x271, "VdEnableHDCP", |_, _| status::SUCCESS.into()),
];

/// Tell [`super::short`] whether xam may give the next picture.
pub(super) fn post(k: &mut Kernel) {
    const MOST: usize = 2;
    let room = k.devices.video.system_pictures.len() < MOST;
    k.w32(k.posted + posted::ROOM, room as u32);
}

/// The mode in [`MODES`] to send next: what a program asked for, or what the
/// user has set.
fn next(k: &Kernel) -> u32 {
    let set = || {
        let size = user_setting(k, HDMI_SIZE)?;
        // Of two modes with a size, the dashboard keeps the one with shorter
        // pauses as minus its height (observed with 1920x1080).
        let (width, height) = (size >> 16, size as i16);
        let chosen = |m: &Mode| (m.width, m.height) == (width, height.unsigned_abs() as u32) && (height > 0 || m.short);
        MODES.iter().position(chosen)
    };
    k.devices.video.asked.unwrap_or_else(|| set().unwrap_or(USUAL) as u32)
}

fn wanted(k: &Kernel) -> &'static Mode {
    &MODES[next(k) as usize]
}

/// The mode that is on the display.
fn sent(k: &Kernel) -> &'static Mode {
    &MODES[k.devices.video.sent.unwrap_or_else(|| next(k)) as usize]
}

/// Have the display go through the lines of the mode that is wanted.
fn send_mode(k: &mut Kernel) {
    let mode = wanted(k);
    k.devices.video.sent = Some(next(k));
    let [lines, first, last] = mode.lines;
    write(k, V_BLANK, first << 16 | last);
    write(k, VLINE_POS, (mode.reserve + 1) << 16 | mode.reserve);
    write(k, V_TOTAL, lines - 1);
}

/// Describe the wanted mode as the Xenia project lists it (`X_VIDEO_MODE`):
/// size, interlaced, wide, high definition, pictures a second, standard. The
/// last words were observed.
fn put_mode(k: &mut Kernel, at: u32, [width, height]: [u32; 2]) {
    let mode = wanted(k);
    let (wide, high) = (wide(k) as u32, mode.high_definition() as u32);
    k.words(at, &[width, height, 0, wide, high, mode.rate, k.region.standard(), mode.number, 3, 0, 0, 0]);
}

/// Tell a program's function about one of [`MODES`], and about the next ones
/// for as long as it answers something else than 0. The record begins with its
/// size (observed).
fn next_mode(k: &mut Kernel, i: usize, at: u32, call: [u32; 2]) {
    let Some(mode) = MODES.get(i) else { return end_of_modes(k, at) };
    let &Mode { width, height, number, short, .. } = mode;
    let television = (width, height) == (640, 480);
    let kind = if television { 0 } else { 0x400 };
    let about = (short as u32) << 24 | (!mode.wide() as u32) << 1 | 1;
    k.words(at, &[0x16 << 16 | width, height << 16 | kind, RATE.to_bits(), about, number]);
    k.w16(at + 0x14, (OVER_HDMI << 8 | 1) as u16);
    k.call(call[0], &[at, call[1]], After::ToldOfMode { i, at, call });
}

pub(crate) fn told_of_mode(k: &mut Kernel, i: usize, at: u32, call: [u32; 2], more: u32) {
    match more {
        0 => end_of_modes(k, at),
        _ => next_mode(k, i + 1, at, call),
    }
}

fn end_of_modes(k: &mut Kernel, record: u32) {
    k.free(record);
    k.machine.cpu_mut().gpr[3] = status::SUCCESS as u64;
}

/// The picture in memory, the part of it that is shown and the size it is shown
/// at, and then the display.
fn display_information(k: &Kernel) -> [u32; 22] {
    let mode = sent(k);
    let [width, height] = mode.picture();
    let both = width << 16 | height;
    let mut info = [0; 22];
    info[0] = both;
    info[4..8].copy_from_slice(&[width, height, width, height]);
    // Observed for modes that are not interlaced. What it means is not known.
    (info[8], info[12]) = (5, 5);
    info[18..].copy_from_slice(&[both, mode.rate, 0, width]);
    info
}

fn write(k: &mut Kernel, register: u32, value: u32) {
    let _ = k.machine.soc.write(gpu::BASE + 4 * register as u64, &value.to_be_bytes());
}

/// An address for the graphics processor to write a number to, with its bytes
/// in the order the other processors have them.
fn in_processor_order(physical: u32) -> u32 {
    physical & 0x1FFF_FFFC | 2
}

/// Have the graphics processor take commands, and the display go through its
/// lines and say when it comes to [`Mode::reserve`] and when a picture is over.
pub(crate) fn start_display(k: &mut Kernel) {
    const TELL: u32 = 0x4000_0011;
    // Its microcode is not needed: this one understands commands as it is.
    write(k, reg::CP_ME_CNTL, 0);
    send_mode(k);
    write(k, INT_MASK, TELL);
    write(k, reg::D1GRPH_ENABLE, 1);
    // Made now, there is still room for it at the end of memory, where it is
    // not in the way of what titles want in one piece (observed).
    let [width, height] = sent(k).picture();
    room_to_keep(k, picture_size(width.next_multiple_of(32), height));
}

/// Bytes of a picture, which is made of tiles with 32 lines.
fn picture_size(pitch: u32, height: u32) -> u32 {
    pitch * height.next_multiple_of(32) * 4
}

fn room_to_keep(k: &mut Kernel, size: u32) -> Option<u32> {
    if let Some((at, _)) = k.devices.video.kept.filter(|kept| kept.1 >= size) {
        return Some(at);
    }
    if let Some((at, _)) = k.devices.video.kept.take() {
        k.memory.free_physical(at);
    }
    let mut find = |low| k.memory.allocate_physical(size, protect::READ_WRITE, low, u32::MAX, PAGE, true);
    let at = find(0x2000_0000 - size).or_else(|| find(0))?;
    k.tidy();
    k.devices.video.kept = Some((at, size));
    Some(at)
}

/// Interrupt no program any more.
fn stop(k: &mut Kernel) {
    write(k, INT_MASK, 0);
    k.devices.video.call = 0;
}

fn tell_xam(k: &mut Kernel, what: u32, about: u32) {
    if let Some(&call) = k.devices.listeners.get(&XAM_LISTENER) {
        // The first argument was always observed to be 0.
        k.call(call, &[0, what, about], After::Nothing);
    }
}

/// Get the display ready for a picture and tell when the graphics processor has
/// got this far. The program then puts the picture's address on the display
/// itself (observed), at the end of the one before. The arguments: where to put
/// the commands, the picture as a texture, where the number of the last finished
/// one goes, the system's own commands, the number, pointers to the address, the
/// format and kind of colours, width and height.
fn swap(k: &mut Kernel, a: &Args) -> Out {
    /// Formats with 10 bits for a colour.
    const DEEP: [u32; 2] = [7, 54];
    let packet = |code: u8, count: usize| 0xC000_0000 | (count as u32 - 1) << 16 | (code as u32) << 8;
    let mut commands = Vec::with_capacity(SWAP);
    let (width, height) = (k.stack_arg(8), k.stack_arg(9));
    let (mut width, mut height) = (k.r32(width), k.r32(height));
    let mut texture: [u32; 6] = std::array::from_fn(|i| k.r32(a[1] + 4 * i as u32));
    let system: [u32; 7] = std::array::from_fn(|i| k.r32(a[3] + 4 * i as u32));
    if system[0] != 0 {
        // xam's commands take the title's picture as the last texture, with
        // smooth edges and sizes, and put it into their own, which is shown.
        const LAST_TEXTURE: u32 = 0x485A;
        const TO_THE_EDGE: u32 = 0x4800;
        const SMOOTH: u32 = 0x0028_0000;
        texture[0] |= TO_THE_EDGE;
        texture[1] = physical_of(texture[1]);
        texture[3] |= SMOOTH;
        commands.push((texture.len() as u32 - 1) << 16 | LAST_TEXTURE);
        commands.extend(texture);
        commands.extend([packet(op::INDIRECT_BUFFER, 2), system[0], system[1]]);
    }
    let mut pitch = (texture[0] >> 22 & 0x1FF) * 32;
    if system[2] != 0 {
        k.w32(a[5], system[2]);
        k.w32(a[6], system[3]);
        (width, height) = (system[5], system[6]);
        pitch = width.next_multiple_of(32);
    }
    let front = physical_of(k.r32(a[5]));
    let format = k.r32(a[6]);
    let deep = DEEP.contains(&(format & 0x3F));
    k.devices.video.shown = Shown { at: front, pitch, width, height, format };
    commands.extend([packet(op::EVENT_WRITE_SHD, 3), 3, in_processor_order(physical_of(a[2])), a[4]]);
    for (register, value) in
        [(reg::D1GRPH_CONTROL, 2 | (deep as u32) << 8), (reg::D1GRPH_PITCH, pitch), (reg::D1GRPH_X_END, width), (reg::D1GRPH_Y_END, height)]
    {
        commands.extend([register, value]);
    }
    commands.push(packet(op::NOP, SWAP - commands.len() - 1));
    commands.resize(SWAP, 0);
    k.words(a[0], &commands);
    tell_xam(k, NEW_PICTURE, 0);
    Out::Nothing
}

fn tell_xam_words(k: &mut Kernel, what: u32, words: &[u32]) {
    const LONGEST: u32 = 22 * 4;
    if k.devices.video.message == 0 {
        k.devices.video.message = k.pool(LONGEST).unwrap_or(0);
    }
    let at = k.devices.video.message;
    k.words(at, words);
    tell_xam(k, what, at);
}

/// The title that ends will draw nothing more.
pub(crate) fn title_leaves_screen(k: &mut Kernel) {
    const TITLE_LEAVES: u32 = 9;
    tell_xam_words(k, TITLE_LEAVES, &[0; 4]);
}

/// Keep the last picture of a title whose memory is about to go, and have xam
/// draw from now on. It fades from that picture to its own.
pub(crate) fn keep_picture(k: &mut Kernel) {
    const KEPT: u32 = 5;
    const VIEW: u32 = 0xE000_0000;
    stop(k);
    let s = k.devices.video.shown;
    let size = picture_size(s.pitch, s.height);
    if size == 0 {
        return;
    }
    let picture = k.bytes(view_of(s.at, VIEW), size as usize);
    let Some(at) = room_to_keep(k, size) else { return };
    k.write(view_of(at, VIEW), &picture);
    k.devices.video.shown.at = at;
    write(k, reg::D1GRPH_PRIMARY_SURFACE_ADDRESS, at);
    tell_xam_words(k, KEPT, &[view_of(at, VIEW), s.width << 16 | s.height, s.format, 0]);
}

/// The display has come to [`Mode::reserve`] or to the end of a picture.
pub(crate) fn displayed(k: &mut Kernel) {
    const PICTURE_OVER: u32 = 1;
    let over = k.machine.soc.gpu.display.status() & PICTURE_OVER != 0;
    line_reached(k);
    if over {
        pass_on(k, BLANK, After::PictureOver);
    }
}

/// The program knows that a picture is over. It looks up the reason, which is
/// there until this is written.
pub(crate) fn picture_over(k: &mut Kernel) {
    write(k, VBLANK_ACK, SEEN);
    // While the reason was there, no other could interrupt.
    line_reached(k);
}

fn line_reached(k: &mut Kernel) {
    const LINE: u32 = 0x1_0000;
    if k.machine.soc.gpu.display.status() & LINE != 0 {
        write(k, VLINE_ACK, SEEN);
        k.reserve();
    }
}

/// The graphics processor has come to a command that asks for an interrupt.
pub(crate) fn commanded(k: &mut Kernel) {
    write(k, reg::CP_INT_ACK, 0x8000_0000);
    pass_on(k, COMMAND, After::Nothing);
}

/// Tell the program. Its function takes a lock, so it is always a deferred
/// call (observed).
fn pass_on(k: &mut Kernel, reason: u32, after: After) {
    let Video { call, argument, system, .. } = k.devices.video;
    match call {
        0 => after.go(k, 0),
        _ => k.defer(call, &[reason, argument], system, after),
    }
}
