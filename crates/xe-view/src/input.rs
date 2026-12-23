//! What drives the console's controller: a gamepad on this computer, the
//! keyboard, or both.

use eframe::egui::{Context, Key};
use gilrs::{Axis, Button, Gilrs};
use xe_machine::pad;

use xe_boot::settings::Settings;

/// Everything the controller's report holds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Controls {
    pub buttons: u16,
    pub triggers: [u8; 2],
    pub sticks: [i16; 4],
}

/// What a control does to the report.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Does {
    Button(u16),
    Trigger(usize),
    /// Push a stick's axis this way.
    Stick(usize, i16),
}

pub struct Control {
    /// In the settings file.
    pub id: &'static str,
    pub name: &'static str,
    pub does: Does,
    keys: &'static [Key],
    /// Sticks always follow the gamepad's own.
    pub button: Option<Button>,
}

const fn button(id: &'static str, name: &'static str, bit: u16, keys: &'static [Key], button: Button) -> Control {
    Control { id, name, does: Does::Button(bit), keys, button: Some(button) }
}

const fn stick(id: &'static str, name: &'static str, axis: usize, to: i16, key: &'static [Key]) -> Control {
    Control { id, name, does: Does::Stick(axis, to), keys: key, button: None }
}

pub const CONTROLS: [Control; 25] = [
    button("a", "A", pad::A, &[Key::Enter, Key::Space], Button::South),
    button("b", "B", pad::B, &[Key::Backspace], Button::East),
    button("x", "X", pad::X, &[Key::X], Button::West),
    button("y", "Y", pad::Y, &[Key::Y], Button::North),
    button("up", "D-pad up", pad::UP, &[Key::ArrowUp], Button::DPadUp),
    button("down", "D-pad down", pad::DOWN, &[Key::ArrowDown], Button::DPadDown),
    button("left", "D-pad left", pad::LEFT, &[Key::ArrowLeft], Button::DPadLeft),
    button("right", "D-pad right", pad::RIGHT, &[Key::ArrowRight], Button::DPadRight),
    button("lb", "Left bumper", pad::LEFT_BUMPER, &[Key::Q, Key::PageUp], Button::LeftTrigger),
    button("rb", "Right bumper", pad::RIGHT_BUMPER, &[Key::O, Key::PageDown], Button::RightTrigger),
    Control { id: "lt", name: "Left trigger", does: Does::Trigger(0), keys: &[Key::E, Key::Num1], button: Some(Button::LeftTrigger2) },
    Control { id: "rt", name: "Right trigger", does: Does::Trigger(1), keys: &[Key::U, Key::Num2], button: Some(Button::RightTrigger2) },
    button("start", "Start", pad::START, &[Key::Tab, Key::End], Button::Start),
    button("back", "Back", pad::BACK, &[Key::Backtick, Key::Delete], Button::Select),
    button("guide", "Guide", pad::GUIDE, &[Key::Home], Button::Mode),
    stick("left-up", "Left stick up", 1, 32767, &[Key::W]),
    stick("left-down", "Left stick down", 1, -32767, &[Key::S]),
    stick("left-left", "Left stick left", 0, -32767, &[Key::A]),
    stick("left-right", "Left stick right", 0, 32767, &[Key::D]),
    button("ls", "Left stick click", pad::LEFT_STICK, &[Key::F], Button::LeftThumb),
    stick("right-up", "Right stick up", 3, 32767, &[Key::I]),
    stick("right-down", "Right stick down", 3, -32767, &[Key::K]),
    stick("right-left", "Right stick left", 2, -32767, &[Key::J]),
    stick("right-right", "Right stick right", 2, 32767, &[Key::L]),
    button("rs", "Right stick click", pad::RIGHT_STICK, &[Key::H], Button::RightThumb),
];

/// Keys the app keeps for itself while the console has the keyboard.
pub const RESERVED: [Key; 7] = [Key::Escape, Key::F3, Key::F5, Key::F8, Key::F9, Key::F11, Key::F12];

const BUTTONS: [Button; 19] = [
    Button::South, Button::East, Button::North, Button::West, Button::C, Button::Z,
    Button::LeftTrigger, Button::LeftTrigger2, Button::RightTrigger, Button::RightTrigger2,
    Button::Select, Button::Start, Button::Mode, Button::LeftThumb, Button::RightThumb,
    Button::DPadUp, Button::DPadDown, Button::DPadLeft, Button::DPadRight,
];

impl Control {
    pub fn keys(&self, s: &Settings) -> Vec<Key> {
        match s.keys.get(self.id) {
            Some(names) => names.iter().filter_map(|n| Key::from_name(n)).collect(),
            None => self.keys.to_vec(),
        }
    }

    fn pad_button(&self, s: &Settings) -> Option<Button> {
        let chosen = s.buttons.get(self.id).and_then(|n| BUTTONS.iter().find(|b| format!("{b:?}") == *n).copied());
        chosen.or(self.button)
    }

    /// Whether `c` has this control held.
    pub fn held(&self, c: &Controls) -> bool {
        match self.does {
            Does::Button(bit) => c.buttons & bit != 0,
            Does::Trigger(t) => c.triggers[t] > 30,
            Does::Stick(axis, to) => c.sticks[axis] as i32 * to.signum() as i32 > 12_000,
        }
    }
}

pub fn key_name(k: Key) -> &'static str {
    match k {
        Key::ArrowUp => "Up arrow",
        Key::ArrowDown => "Down arrow",
        Key::ArrowLeft => "Left arrow",
        Key::ArrowRight => "Right arrow",
        Key::PageUp => "Page Up",
        Key::PageDown => "Page Down",
        k => k.name(),
    }
}

/// What a gamepad calls a button, where it is rather than what is written on
/// it: that differs by maker.
pub fn button_name(b: Button) -> &'static str {
    match b {
        Button::South => "bottom button",
        Button::East => "right button",
        Button::North => "top button",
        Button::West => "left button",
        Button::LeftTrigger => "left bumper",
        Button::RightTrigger => "right bumper",
        Button::LeftTrigger2 => "left trigger",
        Button::RightTrigger2 => "right trigger",
        Button::Select => "select",
        Button::Start => "start",
        Button::Mode => "home",
        Button::LeftThumb => "left stick click",
        Button::RightThumb => "right stick click",
        Button::DPadUp => "d-pad up",
        Button::DPadDown => "d-pad down",
        Button::DPadLeft => "d-pad left",
        Button::DPadRight => "d-pad right",
        _ => "extra button",
    }
}

/// Give a key to one control, and take it from the others.
pub fn set_key(s: &mut Settings, control: &Control, key: Key) {
    for other in &CONTROLS {
        let mut keys = other.keys(s);
        if other.id != control.id && keys.contains(&key) {
            keys.retain(|k| *k != key);
            s.keys.insert(other.id.into(), keys.iter().map(|k| k.name().into()).collect());
        }
    }
    s.keys.insert(control.id.into(), vec![key.name().into()]);
}

/// Give a gamepad's button to one control; the one that had it takes over the
/// button this one had.
pub fn set_button(s: &mut Settings, control: &Control, b: Button) {
    let had = control.pad_button(s);
    let other = CONTROLS.iter().find(|o| o.id != control.id && o.pad_button(s) == Some(b));
    if let (Some(o), Some(had)) = (other, had) {
        s.buttons.insert(o.id.into(), format!("{had:?}"));
    }
    s.buttons.insert(control.id.into(), format!("{b:?}"));
}

/// Seconds a control is held at least. Games look at the controller once per
/// picture and miss what is shorter.
const TAP: f64 = 0.1;

pub struct Input {
    /// None where the system has no gamepad support.
    pads: Option<Gilrs>,
    /// The gamepad used last.
    active: Option<gilrs::GamepadId>,
    /// The button pressed since the last [`Input::read`].
    pub pressed: Option<Button>,
    /// When a key of each control last went down.
    tapped: [f64; CONTROLS.len()],
}

impl Input {
    pub fn new() -> Input {
        Input { pads: Gilrs::new().ok(), active: None, pressed: None, tapped: [f64::NEG_INFINITY; CONTROLS.len()] }
    }

    /// The gamepad in use, or the first that is there.
    pub fn gamepad(&self) -> Option<String> {
        let pads = self.pads.as_ref()?;
        let active = self.active.and_then(|id| pads.connected_gamepad(id));
        active.or_else(|| pads.gamepads().next().map(|g| g.1)).map(|g| g.name().to_string())
    }

    pub fn button(&self, control: &Control, s: &Settings) -> Option<Button> {
        control.pad_button(s)
    }

    pub fn read(&mut self, ctx: &Context, s: &Settings) -> Controls {
        let mut c = ctx.input(|i| {
            let mut c = Controls::default();
            for (control, tapped) in CONTROLS.iter().zip(&mut self.tapped) {
                let keys = control.keys(s);
                if keys.iter().any(|&k| i.key_pressed(k)) {
                    *tapped = i.time;
                }
                if i.time - *tapped >= TAP && !keys.iter().any(|&k| i.key_down(k)) {
                    continue;
                }
                match control.does {
                    Does::Button(bit) => c.buttons |= bit,
                    Does::Trigger(t) => c.triggers[t] = 255,
                    Does::Stick(axis, to) => c.sticks[axis] += to,
                }
            }
            c
        });
        self.pressed = None;
        let Some(pads) = &mut self.pads else { return c };
        while let Some(e) = pads.next_event() {
            self.active = Some(e.id);
            if let gilrs::EventType::ButtonPressed(b, _) = e.event {
                self.pressed = Some(b);
            }
        }
        let Some(g) = self.active.and_then(|id| pads.connected_gamepad(id)) else { return c };
        for control in &CONTROLS {
            let Some(b) = control.pad_button(s) else { continue };
            match control.does {
                Does::Button(bit) if g.is_pressed(b) => c.buttons |= bit,
                Does::Trigger(t) => c.triggers[t] = c.triggers[t].max((g.button_data(b).map_or(0.0, |d| d.value()) * 255.0) as u8),
                _ => {}
            }
        }
        for (s, a) in c.sticks.iter_mut().zip([Axis::LeftStickX, Axis::LeftStickY, Axis::RightStickX, Axis::RightStickY]) {
            if *s == 0 {
                *s = (g.value(a) * 32767.0) as i16;
            }
        }
        c
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui;

    use super::*;

    #[test]
    fn a_short_tap_lasts_long_enough_for_the_console() {
        let key = |pressed| egui::Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
        let ctx = Context::default();
        let mut input = Input { pads: None, active: None, pressed: None, tapped: [f64::NEG_INFINITY; CONTROLS.len()] };
        let mut buttons = |time, events| {
            let mut read = 0;
            let raw = egui::RawInput { time: Some(time), events, focused: true, ..Default::default() };
            let _ = ctx.run_ui(raw, |ui| read = input.read(ui.ctx(), &Settings::default()).buttons);
            read
        };
        let Does::Button(a) = CONTROLS[0].does else { panic!() };
        assert_eq!(buttons(1.0, vec![key(true), key(false)]), a);
        assert_eq!(buttons(1.02, vec![]), a);
        assert_eq!(buttons(1.5, vec![]), 0);
    }

    #[test]
    fn no_key_stands_for_two_controls_or_is_taken_from_the_app() {
        let s = Settings::default();
        let mut keys: Vec<Key> = CONTROLS.iter().flat_map(|c| c.keys(&s)).chain(RESERVED).collect();
        let all = keys.len();
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), all);
    }

    #[test]
    fn a_key_given_to_one_control_leaves_the_other() {
        let mut s = Settings::default();
        let [a, b] = [&CONTROLS[0], &CONTROLS[1]];
        set_key(&mut s, b, Key::Space);
        assert_eq!((a.keys(&s), b.keys(&s)), (vec![Key::Enter], vec![Key::Space]));
    }

    #[test]
    fn buttons_trade_places() {
        let mut s = Settings::default();
        let [a, b] = [&CONTROLS[0], &CONTROLS[1]];
        set_button(&mut s, a, Button::East);
        assert_eq!((a.pad_button(&s), b.pad_button(&s)), (Some(Button::East), Some(Button::South)));
    }
}
