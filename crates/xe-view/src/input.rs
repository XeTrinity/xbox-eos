//! What drives the console's controller: a gamepad on this computer, the
//! keyboard, or both.

use eframe::egui::{Context, Key};
use gilrs::{Axis, Button, Gilrs};
use xe_boot::controls::{CONTROLS, Control, Does};
use xe_boot::settings::Settings;

use crate::guide;

/// Everything the controller's report holds.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Controls {
    pub buttons: u16,
    pub triggers: [u8; 2],
    pub sticks: [i16; 4],
}

const BUTTONS: [Button; 17] = [
    Button::South,
    Button::East,
    Button::North,
    Button::West,
    Button::LeftTrigger,
    Button::LeftTrigger2,
    Button::RightTrigger,
    Button::RightTrigger2,
    Button::Select,
    Button::Start,
    Button::Mode,
    Button::LeftThumb,
    Button::RightThumb,
    Button::DPadUp,
    Button::DPadDown,
    Button::DPadLeft,
    Button::DPadRight,
];

/// A gamepad's button by its name in the settings file.
fn button(name: &str) -> Option<Button> {
    BUTTONS.into_iter().find(|b| format!("{b:?}") == name)
}

/// What stands for a control.
struct Binding {
    does: Does,
    keys: Vec<Key>,
    button: Option<Button>,
    /// When one of the keys last went down.
    tapped: f64,
}

/// Seconds a control is held at least. Games look at the controller once per
/// picture and miss what is shorter.
const TAP: f64 = 0.1;

pub struct Input {
    /// None where the system has no gamepad support.
    pads: Option<Gilrs>,
    /// The gamepad used last.
    active: Option<gilrs::GamepadId>,
    bindings: Vec<Binding>,
    guide: Box<dyn FnMut(f64) -> bool>,
}

impl Input {
    pub fn new(s: &Settings) -> Input {
        let bind = |c: &Control| Binding {
            does: c.does,
            keys: c.keys(s).into_iter().filter_map(Key::from_name).collect(),
            button: c.button(s).and_then(button),
            tapped: f64::NEG_INFINITY,
        };
        Input { pads: Gilrs::new().ok(), active: None, bindings: CONTROLS.iter().map(bind).collect(), guide: guide::reader() }
    }

    /// The gamepad in use, or the first that is there.
    pub fn gamepad(&self) -> Option<String> {
        let pads = self.pads.as_ref()?;
        let active = self.active.and_then(|id| pads.connected_gamepad(id));
        active.or_else(|| pads.gamepads().next().map(|g| g.1)).map(|g| g.name().to_string())
    }

    pub fn read(&mut self, ctx: &Context) -> Controls {
        let mut c = ctx.input(|i| {
            let mut c = Controls::default();
            // Windows tells of this button to programs in the background too.
            let guide = i.focused && (self.guide)(i.time);
            for b in &mut self.bindings {
                if b.keys.iter().any(|&k| i.key_pressed(k)) || guide && b.button == Some(Button::Mode) {
                    b.tapped = i.time;
                }
                if i.time - b.tapped >= TAP && !b.keys.iter().any(|&k| i.key_down(k)) {
                    continue;
                }
                match b.does {
                    Does::Button(bit) => c.buttons |= bit,
                    Does::Trigger(t) => c.triggers[t] = 255,
                    Does::Stick(axis, to) => c.sticks[axis] += to,
                }
            }
            c
        });
        let Some(pads) = &mut self.pads else { return c };
        while let Some(e) = pads.next_event() {
            self.active = Some(e.id);
        }
        let Some(g) = self.active.and_then(|id| pads.connected_gamepad(id)) else { return c };
        for binding in &self.bindings {
            let Some(b) = binding.button else { continue };
            match binding.does {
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
    use std::cell::Cell;
    use std::rc::Rc;

    use eframe::egui;
    use xe_boot::controls;

    use super::*;

    #[test]
    fn a_short_tap_lasts_long_enough_for_the_console() {
        let key = |pressed| egui::Event::Key { key: Key::Enter, physical_key: None, pressed, repeat: false, modifiers: Default::default() };
        let ctx = Context::default();
        let guide = Rc::new(Cell::new(false));
        let down = guide.clone();
        let mut input = Input { pads: None, guide: Box::new(move |_| down.get()), ..Input::new(&Settings::default()) };
        let mut buttons = |time, events| {
            let mut read = 0;
            let raw = egui::RawInput { time: Some(time), events, focused: true, ..Default::default() };
            let _ = ctx.run_ui(raw, |ui| read = input.read(ui.ctx()).buttons);
            read
        };
        let Does::Button(a) = CONTROLS[0].does else { panic!() };
        assert_eq!(buttons(1.0, vec![key(true), key(false)]), a);
        assert_eq!(buttons(1.02, vec![]), a);
        assert_eq!(buttons(1.5, vec![]), 0);
        guide.set(true);
        assert_eq!(buttons(2.0, vec![]), xe_machine::pad::GUIDE);
        guide.set(false);
        assert_eq!(buttons(2.02, vec![]), xe_machine::pad::GUIDE);
        assert_eq!(buttons(2.5, vec![]), 0);
    }

    fn with_guide_down(s: &Settings, focused: bool) -> Controls {
        let mut input = Input { pads: None, guide: Box::new(|_| true), ..Input::new(s) };
        let mut read = Controls::default();
        let raw = egui::RawInput { focused, ..Default::default() };
        let _ = Context::default().run_ui(raw, |ui| read = input.read(ui.ctx()));
        read
    }

    #[test]
    fn the_guide_button_reaches_the_console_only_while_its_window_is_in_front() {
        let s = Settings::default();
        assert_eq!(with_guide_down(&s, true), Controls { buttons: xe_machine::pad::GUIDE, ..Default::default() });
        assert_eq!(with_guide_down(&s, false), Controls::default());
    }

    #[test]
    fn the_guide_button_can_stand_for_another_control() {
        let mut s = Settings::default();
        Control::by_id("a").unwrap().set_button(&mut s, "Mode").unwrap();
        assert_eq!(with_guide_down(&s, true).buttons, xe_machine::pad::A);
        let mut s = Settings::default();
        Control::by_id("rt").unwrap().set_button(&mut s, "Mode").unwrap();
        assert_eq!(with_guide_down(&s, true), Controls { triggers: [0, 255], ..Default::default() });
    }

    #[test]
    fn whatever_the_launcher_offers_is_a_key_or_button_here() {
        for (web, name) in controls::keys() {
            assert_eq!(Key::from_name(&name).map(Key::name), Some(&*name));
            assert_eq!(Key::from_name(&web), Key::from_name(&name), "{web}");
        }
        assert!(controls::BUTTONS.iter().all(|b| button(b.0).is_some()));
    }
}
