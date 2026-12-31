//! The network adapters. There is no driver for them yet, so to programs no
//! cable is plugged in.

use super::Table;
use crate::after::After;
use crate::kernel::{Out, status};

/// Size of what a program gets when it attaches to the adapters.
const CLIENT_SIZE: u32 = 0x40;
/// Options of a client.
mod option {
    /// The lowest bit tells whether there is a wireless one that works.
    pub const WIRELESS: u32 = 0x2AF9;
    /// More about that one. Not all of it is understood, but the dashboard
    /// gives a record of 0 for "nothing".
    pub const WIRELESS_DETAILS: u32 = 0x2AFC;
    pub const ADAPTERS: u32 = 0x2733;
}
/// Both the wired and the wireless adapter.
const ALL_ADAPTERS: u32 = 3;

pub(super) const TABLE: Table = &[
    (0x201, "NicSetUnicastAddress", |_, _| Out::Nothing),
    (0x202, "NicAttach", |k, a| {
        // ({2 numbers, a context, functions to call when a packet has come, when
        // one has been sent and one more}, out). As observed.
        let Some(at) = k.pool(CLIENT_SIZE) else { return 0.into() };
        let (context, sent) = (k.r32(a[0] + 8), k.r32(a[0] + 0x10));
        k.words(at, &[context, sent]);
        k.w32(a[1], at);
        1.into()
    }),
    (0x204, "NicXmit", |k, a| {
        // (client, flag, data, size, packet). It goes nowhere without a cable.
        let (context, sent) = (k.r32(a[0]), k.r32(a[0] + 4));
        k.call(sent, &[context, a[4]], After::Nothing);
        Out::Nothing
    }),
    (0x203, "NicDetach", |k, a| {
        k.free(a[0]);
        Out::Nothing
    }),
    (0x205, "NicUpdateMcastMembership", |_, _| status::SUCCESS.into()),
    (0x206, "NicFlushXmitQueue", |_, _| Out::Nothing),
    (0x209, "NicGetStats", |k, a| {
        const SIZE: u32 = 0x60;
        k.fill(a[1], SIZE, 0);
        status::SUCCESS.into()
    }),
    (0x20A, "NicGetOpt", |k, a| {
        // (client, option, out, room and size)
        let value = match a[1] {
            option::ADAPTERS => ALL_ADAPTERS,
            option::WIRELESS => 0,
            option::WIRELESS_DETAILS => {
                let size = k.r32(a[3]).min(0x100);
                k.fill(a[2], size, 0);
                return status::SUCCESS.into();
            }
            n => return Out::Stop(format!("option {n:#x} is not known")),
        };
        k.w32(a[2], value);
        k.w32_opt(a[3], 4);
        status::SUCCESS.into()
    }),
];
