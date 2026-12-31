//! What programs do with a camera they have opened. None is connected, so
//! none can be opened, and these answer the same as `XUsbcamCreate`.

use super::Table;
use crate::kernel::{Args, Kernel, Out};

/// The Windows error for a device that is not connected.
const NO_DEVICE: u32 = 1167;

pub(super) const TABLE: Table = &[
    (0x21A, "XUsbcamSetCaptureMode", no_camera),
    (0x21B, "XUsbcamGetConfig", no_camera),
    (0x21C, "XUsbcamSetConfig", no_camera),
    (0x21E, "XUsbcamReadFrame", no_camera),
    (0x21F, "XUsbcamSnapshot", no_camera),
    (0x220, "XUsbcamSetView", no_camera),
    (0x221, "XUsbcamGetView", no_camera),
    (0x264, "XUsbcamReset", no_camera),
];

fn no_camera(_: &mut Kernel, _: &Args) -> Out {
    NO_DEVICE.into()
}
