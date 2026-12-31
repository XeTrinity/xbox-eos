//! A wired Xbox 360 controller as a USB device.

use crate::dma::Dma;
use crate::xsm3::Security;

/// What the device does with a packet.
pub enum Answer {
    Data(Vec<u8>),
    Taken,
    /// Nothing yet: the host tries again in a later frame.
    NotReady,
    Stall,
}

/// Buttons, as they are numbered in the input report.
pub const UP: u16 = 1 << 0;
pub const DOWN: u16 = 1 << 1;
pub const LEFT: u16 = 1 << 2;
pub const RIGHT: u16 = 1 << 3;
pub const START: u16 = 1 << 4;
pub const BACK: u16 = 1 << 5;
pub const LEFT_STICK: u16 = 1 << 6;
pub const RIGHT_STICK: u16 = 1 << 7;
pub const LEFT_BUMPER: u16 = 1 << 8;
pub const RIGHT_BUMPER: u16 = 1 << 9;
pub const GUIDE: u16 = 1 << 10;
pub const A: u16 = 1 << 12;
pub const B: u16 = 1 << 13;
pub const X: u16 = 1 << 14;
pub const Y: u16 = 1 << 15;

/// The buttons by name.
pub const NAMES: [(&str, u16); 15] = [
    ("up", UP),
    ("down", DOWN),
    ("left", LEFT),
    ("right", RIGHT),
    ("start", START),
    ("back", BACK),
    ("ls", LEFT_STICK),
    ("rs", RIGHT_STICK),
    ("lb", LEFT_BUMPER),
    ("rb", RIGHT_BUMPER),
    ("guide", GUIDE),
    ("a", A),
    ("b", B),
    ("x", X),
    ("y", Y),
];

const DEVICE: [u8; 18] = [18, 1, 0, 2, 0xFF, 0xFF, 0xFF, 8, 0x5E, 4, 0x8E, 2, 0x14, 1, 1, 2, 3, 1];

/// Four interfaces: the pad, the headset, an expansion port and the
/// security chip.
#[rustfmt::skip]
const CONFIGURATION: [u8; 153] = [
    9, 2, 153, 0, 4, 1, 0, 0xA0, 250,
    9, 4, 0, 0, 2, 0xFF, 0x5D, 1, 0,
    17, 0x21, 0, 1, 1, 0x25, 0x81, 20, 0, 0, 0, 0, 0x13, 1, 8, 0, 0,
    7, 5, 0x81, 3, 32, 0, 4,
    7, 5, 0x01, 3, 32, 0, 8,
    9, 4, 1, 0, 4, 0xFF, 0x5D, 3, 0,
    27, 0x21, 0, 1, 1, 1, 0x82, 0x40, 1, 2, 32, 0x16, 0x83, 0, 0, 0, 0, 0, 0, 0x16, 3, 0, 0, 0, 0, 0, 0,
    7, 5, 0x82, 3, 32, 0, 2,
    7, 5, 0x02, 3, 32, 0, 4,
    7, 5, 0x83, 3, 32, 0, 64,
    7, 5, 0x03, 3, 32, 0, 16,
    9, 4, 2, 0, 1, 0xFF, 0x5D, 2, 0,
    9, 0x21, 0, 1, 1, 0x22, 0x84, 7, 0,
    7, 5, 0x84, 3, 32, 0, 16,
    9, 4, 3, 0, 0, 0xFF, 0xFD, 0x13, 4,
    6, 0x41, 0, 1, 1, 3,
];

#[derive(Debug, Clone, Default)]
pub struct Pad {
    pub address: u8,
    /// The address takes effect after the status stage.
    next_address: u8,
    configuration: u8,
    /// The control request being answered.
    request: [u8; 8],
    /// Data still to go to the host, or received from it so far.
    data: Vec<u8>,
    buttons: u16,
    triggers: [u8; 2],
    /// Left x, y, right x, y; up and right are positive.
    sticks: [i16; 4],
    /// The state differs from the last report sent.
    changed: bool,
    pub security: Security,
    /// Every control request so far and whether it was carried out.
    pub log: Vec<([u8; 8], bool)>,
}

impl Pad {
    pub fn reset(&mut self) {
        (self.address, self.next_address, self.configuration) = (0, 0, 0);
        self.changed = true;
    }

    pub fn press(&mut self, button: u16, down: bool) {
        let b = if down { self.buttons | button } else { self.buttons & !button };
        self.changed |= b != self.buttons;
        self.buttons = b;
    }

    /// Move the control with this name, as [`NAMES`], `lt` and `rt` (0 to
    /// 100) or the sticks' `lx`, `ly`, `rx` and `ry` (-100 to 100) have it.
    /// Buttons are down unless it is 0. False if there is none.
    pub fn hold(&mut self, name: &str, to: i32) -> bool {
        let (buttons, mut triggers, mut sticks) = (self.buttons, self.triggers, self.sticks);
        if let Some(n) = NAMES.iter().find(|n| n.0 == name) {
            self.press(n.1, to != 0);
        } else if let Some(t) = ["lt", "rt"].iter().position(|&n| n == name) {
            triggers[t] = (to.clamp(0, 100) * 255 / 100) as u8;
            self.set(buttons, triggers, sticks);
        } else if let Some(s) = ["lx", "ly", "rx", "ry"].iter().position(|&n| n == name) {
            sticks[s] = (to.clamp(-100, 100) * 32767 / 100) as i16;
            self.set(buttons, triggers, sticks);
        } else {
            return false;
        }
        true
    }

    pub fn set(&mut self, buttons: u16, triggers: [u8; 2], sticks: [i16; 4]) {
        self.changed |= (buttons, triggers, sticks) != (self.buttons, self.triggers, self.sticks);
        (self.buttons, self.triggers, self.sticks) = (buttons, triggers, sticks);
    }

    /// Buttons, triggers and sticks, as [`Pad::set`] takes them.
    pub fn state(&self) -> (u16, [u8; 2], [i16; 4]) {
        (self.buttons, self.triggers, self.sticks)
    }

    /// The same, as it goes over the cable.
    pub fn report(&self) -> Vec<u8> {
        let mut r = vec![0, 20];
        r.extend(self.buttons.to_le_bytes());
        r.extend(self.triggers);
        r.extend(self.sticks.iter().flat_map(|s| s.to_le_bytes()));
        r.resize(20, 0);
        r
    }

    fn string(n: u8) -> Option<Vec<u8>> {
        let text = match n {
            0 => return Some(vec![4, 3, 9, 4]),
            1 => "\u{a9}Microsoft Corporation",
            2 => "Controller",
            3 => "0000001",
            4 => "Xbox Security Method 3, Version 1.00, \u{a9} 2005 Microsoft Corporation. All rights reserved.",
            _ => return None,
        };
        let mut out = vec![0, 3];
        out.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        out[0] = out.len() as u8;
        Some(out)
    }

    /// The data a request asks for. None to refuse it.
    fn reply(&mut self) -> Option<Vec<u8>> {
        let r = self.request;
        match (r[0], r[1]) {
            (0x80, 0) => Some(vec![0, 0]),
            (0x81 | 0x82, 0) => Some(vec![0, 0]),
            (0x80, 6) => match r[3] {
                1 => Some(DEVICE.to_vec()),
                2 => Some(CONFIGURATION.to_vec()),
                3 => Pad::string(r[2]),
                _ => None,
            },
            (0x80, 8) => Some(vec![self.configuration]),
            (0x81, 10) => Some(vec![0]),
            (0xC1, 0x81) => Some(Security::identity()),
            (0xC1, 0x83) => Some(self.security.answer.clone()),
            // Done computing the answer.
            (0xC1, 0x86) => Some(vec![2, 0]),
            _ => None,
        }
    }

    /// A request with no data, or whose data has all arrived. False to
    /// refuse it.
    fn act(&mut self) -> bool {
        let r = self.request;
        match (r[0], r[1]) {
            (0, 5) => self.next_address = r[2],
            (0, 9) => {
                self.configuration = r[2];
                self.changed = true;
            }
            (0..=2, 1 | 3) | (1, 11) | (0x41, 0x84) => {}
            (0x41, 0x82) => return self.security.challenge(&self.data).is_some(),
            (0x41, 0x87) => return self.security.verify(&self.data).is_some(),
            _ => return false,
        }
        true
    }

    pub fn setup(&mut self, data: &[u8], ram: &mut dyn Dma) -> Answer {
        let Ok(r): Result<[u8; 8], _> = data.try_into() else { return Answer::Stall };
        if r[0] == 0x41 {
            self.security.find_tables(ram);
        }
        self.request = r;
        self.data.clear();
        if r[0] & 0x80 != 0 {
            let reply = self.reply();
            self.log.push((r, reply.is_some()));
            match reply {
                Some(mut d) => {
                    d.truncate(u16::from_le_bytes([r[6], r[7]]) as usize);
                    self.data = d;
                }
                // Refused in the data stage: a setup packet is always taken.
                None => self.request = [0xFF; 8],
            }
        }
        Answer::Taken
    }

    pub fn input(&mut self, endpoint: u8, size: usize) -> Answer {
        match endpoint {
            0 if self.request == [0xFF; 8] => Answer::Stall,
            0 if self.request[0] & 0x80 != 0 => {
                let rest = self.data.split_off(size.min(self.data.len()));
                Answer::Data(std::mem::replace(&mut self.data, rest))
            }
            0 => {
                // The status stage of a request to the device.
                let ok = self.act();
                self.log.push((self.request, ok));
                if !ok {
                    return Answer::Stall;
                }
                self.address = self.next_address;
                Answer::Data(Vec::new())
            }
            1 if self.changed && self.configuration != 0 => {
                self.changed = false;
                Answer::Data(self.report())
            }
            _ => Answer::NotReady,
        }
    }

    pub fn output(&mut self, endpoint: u8, data: &[u8]) -> Answer {
        if endpoint == 0 && self.request[0] & 0x80 == 0 {
            self.data.extend(data);
        }
        Answer::Taken
    }
}

xe_state::state!(Pad {
    address, next_address, configuration, request, data, buttons, triggers, sticks, changed, security,
} skip { log });
