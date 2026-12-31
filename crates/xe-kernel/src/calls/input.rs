//! Controllers, keyboards and headsets.
//!
//! The controller of the emulated USB port is looked at directly, without the
//! USB packets that the real kernel exchanges with one. What programs get to
//! see of it was observed there. The layout of the state is described by the
//! Xenia project (`X_INPUT_STATE`).

use xe_machine::pad::GUIDE;

use super::Table;
use super::hardware::listen;
use super::short::posted;
use crate::after::After;
use crate::kernel::{Args, Kernel, Out, status};

const ON_SYSTEM_REQUEST: u32 = 0x20C;
const ON_BINDING: u32 = 0x20D;

/// The name of the one controller there is.
const PAD: u32 = 0x2000_0000;
const NO_PAD: u32 = u32::MAX;
const USER: u32 = 0;
/// How long the guide button is held for its other meaning, in units of
/// 100 ns.
const LONG: u64 = 20_000_000;

/// A wired controller: its type and features, which parts of the state it has,
/// the strength its motors have, and its maker, model and version.
const CAPABILITIES: [u32; 7] = [0x0101_000C, 0xF7FF_0101, 0x0001_0001, 0x0001_0001, 0x0100_0100, 0x045E_028E, 0x0114_0000];

#[derive(Default)]
pub(crate) struct Input {
    /// What programs know the device by, or 0 without one.
    device: u32,
    /// How often the state has changed, and what it is.
    changes: u32,
    state: [u32; 3],
    /// Since when the guide button has been down, until that is reported.
    guide: Option<u64>,
}

xe_state::state!(Input { device, changes, state, guide });

pub(super) const TABLE: Table = &[
    (ON_SYSTEM_REQUEST, "DrvSetSysReqCallback", |k, a| listen(k, ON_SYSTEM_REQUEST, a[0])),
    (ON_BINDING, "DrvSetUserBindingCallback", |k, a| listen(k, ON_BINDING, a[0])),
    (0x386, "XInputdSetFailedConnectionOrBindCallback", |k, a| listen(k, 0x386, a[0])),
    // Only the betas 16091 to 16133 call it. It has no public name, and no NAND
    // to watch has a kernel with it: 15574 has no such number, and later systems
    // do not use it. They name one of xam's functions with it at the start, as
    // with the one before. What that waits for is not known, so it is never told.
    (0x387, "a callback of betas", |k, a| listen(k, 0x387, a[0])),
    (0x385, "XInputdGetFailedConnectionOrBind", |k, a| {
        k.w32(a[0], 0);
        status::SUCCESS.into()
    }),
    (0x388, "XInputdSetMinMaxAuthDelay", |_, _| Out::Nothing),
    (0x1E5, "XInputdGetCapabilities", |k, a| {
        // (controller, out, out: always 0)
        if !connected(k, a[0]) {
            return status::DEVICE_NOT_CONNECTED.into();
        }
        k.words(a[1], &CAPABILITIES);
        k.w32_opt(a[2], 0);
        status::SUCCESS.into()
    }),
    (0x1EC, "XInputdGetDeviceStats", |k, a| {
        // What these say about a wired controller is not known.
        if !connected(k, a[0]) {
            return status::DEVICE_NOT_CONNECTED.into();
        }
        k.words(a[2], &[3, 4, 3, PAD, 0]);
        status::SUCCESS.into()
    }),
    // A wired one has no such light.
    (0x1EE, "XInputdSetRingOfLight", |_, _| status::DEVICE_NOT_CONNECTED.into()),
    // Nor a radio.
    (0x1EF, "XInputdSetRFPowerMode", |_, _| status::DEVICE_NOT_CONNECTED.into()),
    // Called when a message shows on the screen (observed).
    (0x1E8, "XInputdNotify", |_, _| status::SUCCESS.into()),
    // What a wired controller of this kind cannot do (observed).
    (0x27F, "XInputdSendStayAliveRequest", |_, _| status::UNSUCCESSFUL.into()),
    (0x286, "XInputdFFDeviceControl", |_, _| status::UNSUCCESSFUL.into()),
    (0x287, "XInputdFFSetDeviceGain", |_, _| status::UNSUCCESSFUL.into()),
    (0x289, "XInputdFFSetRumble", |_, _| status::UNSUCCESSFUL.into()),
    (0x2E0, "XInputdControl", |_, _| status::UNSUCCESSFUL.into()),
    (0x1E9, "XInputdRawState", raw_state),
    // No keyboard or headset is plugged in.
    (0x1EA, "HidGetCapabilities", |_, _| status::DEVICE_NOT_CONNECTED.into()),
    (0x1EB, "HidReadKeys", |_, _| status::DEVICE_NOT_CONNECTED.into()),
    (0x1F1, "HidGetLastInputTime", |_, _| status::DEVICE_NOT_CONNECTED.into()),
    // (user, out): whether caps lock and the like are on.
    (0x2C9, "XInputdGetTextDeviceKeyLocks", |k, a| {
        k.w32(a[1], 0);
        status::SUCCESS.into()
    }),
    // (user, locks): asked for when the keyboard on the screen closes, and
    // accepted without a real one (observed).
    (0x2C8, "XInputdSetTextDeviceKeyLocks", |_, _| status::SUCCESS.into()),
    (0x277, "XInputdReadTextKeystroke", |_, _| status::NO_INPUT.into()),
    (0x2AD, "XInputdGetLastTextInputTime", |_, _| status::NO_INPUT.into()),
    (0x35C, "XVoicedIsActiveProcess", |_, _| true.into()),
];

/// Tell the functions in [`super::short`] about the controller.
pub(super) fn post(k: &mut Kernel) {
    let input = &k.devices.input;
    let pad = if input.device != 0 { PAD } else { NO_PAD };
    let [buttons, left, right] = input.state;
    let words = [pad, input.changes, buttons, left, right];
    k.words(k.posted + posted::PAD, &words);
}

/// (controller, number of the report, 1 to send it, {the report, its size as a
/// byte, how often it changed})
fn raw_state(k: &mut Kernel, a: &Args) -> Out {
    const SIZE: u32 = 0x20;
    const CHANGES: u32 = 0x24;
    if !connected(k, a[0]) {
        return status::DEVICE_NOT_CONNECTED.into();
    }
    match (a[1], a[2]) {
        (0, 0) => {
            let size = k.r8(a[3] + SIZE) as usize;
            let mut report = k.machine.soc.usb.pad.report();
            report.resize(size, 0);
            k.w32(a[3] + CHANGES, k.devices.input.changes);
            k.write(a[3], &report);
            status::SUCCESS.into()
        }
        // The motors are not passed on.
        (0, 1) => status::SUCCESS.into(),
        _ => status::UNSUCCESSFUL.into(),
    }
}

fn connected(k: &Kernel, pad: u32) -> bool {
    pad == PAD && k.devices.input.device != 0
}

/// Look at the controller, and tell xam if it came, went or wants the guide.
pub(crate) fn turn(k: &mut Kernel) {
    let plugged = k.machine.soc.usb.plugged();
    if plugged != (k.devices.input.device != 0) {
        let Some(&call) = k.devices.listeners.get(&ON_BINDING) else { return };
        // xam only looks whether it is 0.
        let device = if plugged { k.kernel_module } else { 0 };
        k.devices.input = Input { device, ..Input::default() };
        post(k);
        k.defer(call, &[device, PAD, USER, !plugged as u32, 0], true, After::Nothing);
        return;
    }
    if !plugged {
        return;
    }
    let (buttons, triggers, sticks) = k.machine.soc.usb.pad.state();
    let [lx, ly, rx, ry] = sticks.map(|s| s as u16 as u32);
    let state = [(buttons as u32) << 16 | u16::from_be_bytes(triggers) as u32, lx << 16 | ly, rx << 16 | ry];
    let now = k.now();
    let input = &mut k.devices.input;
    let down = |state: u32| state >> 16 & GUIDE as u32 != 0;
    if input.changes == 0 || state != input.state {
        if down(state[0]) && !down(input.state[0]) {
            input.guide = Some(now);
        }
        input.changes += 1;
        input.state = state;
        post(k);
    }
    let input = &mut k.devices.input;
    let long = input.guide.is_some_and(|since| now - since >= LONG);
    if long || !down(state[0]) && input.guide.is_some() {
        input.guide = None;
        if let Some(&call) = k.devices.listeners.get(&ON_SYSTEM_REQUEST).filter(|&&c| c != 0) {
            k.defer(call, &[PAD, USER, long as u32], true, After::Nothing);
        }
    }
}
