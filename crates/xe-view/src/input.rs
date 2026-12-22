//! What drives the console's controller: a gamepad on this computer, the
//! keyboard, or both.

use eframe::egui::{Context, Key};
use gilrs::{Axis, Button, Gilrs};
use xe_machine::pad;

/// Everything the controller's report holds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Controls {
    pub buttons: u16,
    pub triggers: [u8; 2],
    pub sticks: [i16; 4],
}

const KEYS: [(Key, u16); 13] = [
    (Key::ArrowUp, pad::UP),
    (Key::ArrowDown, pad::DOWN),
    (Key::ArrowLeft, pad::LEFT),
    (Key::ArrowRight, pad::RIGHT),
    (Key::Enter, pad::A),
    (Key::Backspace, pad::B),
    (Key::X, pad::X),
    (Key::Y, pad::Y),
    (Key::Home, pad::GUIDE),
    (Key::PageUp, pad::LEFT_BUMPER),
    (Key::PageDown, pad::RIGHT_BUMPER),
    (Key::End, pad::START),
    (Key::Delete, pad::BACK),
];
const TRIGGER_KEYS: [Key; 2] = [Key::Num1, Key::Num2];
/// Keys that push the left stick: axis, direction.
const STICK_KEYS: [(Key, usize, i16); 4] = [(Key::J, 0, -32767), (Key::L, 0, 32767), (Key::K, 1, -32767), (Key::I, 1, 32767)];

/// For the viewer's help line.
pub const HELP: &str = "arrows, Enter = A, Backspace = B, X, Y, Home = Guide, PgUp/PgDn = bumpers, 1/2 = triggers, IJKL = left stick, \
                        End = Start, Del = Back";

const BUTTONS: [(Button, u16); 15] = [
    (Button::DPadUp, pad::UP),
    (Button::DPadDown, pad::DOWN),
    (Button::DPadLeft, pad::LEFT),
    (Button::DPadRight, pad::RIGHT),
    (Button::Start, pad::START),
    (Button::Select, pad::BACK),
    (Button::LeftThumb, pad::LEFT_STICK),
    (Button::RightThumb, pad::RIGHT_STICK),
    (Button::LeftTrigger, pad::LEFT_BUMPER),
    (Button::RightTrigger, pad::RIGHT_BUMPER),
    (Button::Mode, pad::GUIDE),
    (Button::South, pad::A),
    (Button::East, pad::B),
    (Button::West, pad::X),
    (Button::North, pad::Y),
];

pub struct Input {
    /// None where the system has no gamepad support.
    pads: Option<Gilrs>,
    /// The gamepad used last.
    active: Option<gilrs::GamepadId>,
}

impl Input {
    pub fn new() -> Input {
        Input { pads: Gilrs::new().ok(), active: None }
    }

    pub fn read(&mut self, ctx: &Context) -> Controls {
        let mut c = ctx.input(|i| {
            let mut c = Controls::default();
            for (_, b) in KEYS.iter().filter(|k| i.key_down(k.0)) {
                c.buttons |= b;
            }
            c.triggers = TRIGGER_KEYS.map(|k| if i.key_down(k) { 255 } else { 0 });
            for &(k, axis, push) in &STICK_KEYS {
                if i.key_down(k) {
                    c.sticks[axis] += push;
                }
            }
            c
        });
        let Some(pads) = &mut self.pads else { return c };
        while let Some(e) = pads.next_event() {
            self.active = Some(e.id);
        }
        let Some(g) = self.active.and_then(|id| pads.connected_gamepad(id)) else { return c };
        for (_, b) in BUTTONS.iter().filter(|b| g.is_pressed(b.0)) {
            c.buttons |= b;
        }
        for (t, b) in c.triggers.iter_mut().zip([Button::LeftTrigger2, Button::RightTrigger2]) {
            *t = (*t).max((g.button_data(b).map_or(0.0, |d| d.value()) * 255.0) as u8);
        }
        for (s, a) in c.sticks.iter_mut().zip([Axis::LeftStickX, Axis::LeftStickY, Axis::RightStickX, Axis::RightStickY]) {
            if *s == 0 {
                *s = (g.value(a) * 32767.0) as i16;
            }
        }
        c
    }
}
