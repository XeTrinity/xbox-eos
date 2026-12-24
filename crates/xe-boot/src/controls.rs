//! The parts of the console's controller, and which keys and gamepad buttons
//! stand for them. The launcher changes that and the console goes by it.

use xe_machine::pad;

use crate::settings::Settings;

/// What a control does to the controller's report.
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
    keys: &'static [&'static str],
    /// Sticks always follow the gamepad's own.
    button: Option<&'static str>,
}

const fn button(id: &'static str, name: &'static str, bit: u16, keys: &'static [&'static str], button: &'static str) -> Control {
    Control { id, name, does: Does::Button(bit), keys, button: Some(button) }
}

const fn trigger(id: &'static str, name: &'static str, n: usize, keys: &'static [&'static str], button: &'static str) -> Control {
    Control { id, name, does: Does::Trigger(n), keys, button: Some(button) }
}

const fn stick(id: &'static str, name: &'static str, axis: usize, to: i16, keys: &'static [&'static str]) -> Control {
    Control { id, name, does: Does::Stick(axis, to), keys, button: None }
}

pub const CONTROLS: [Control; 25] = [
    button("a", "A", pad::A, &["Enter", "Space"], "South"),
    button("b", "B", pad::B, &["Backspace"], "East"),
    button("x", "X", pad::X, &["X"], "West"),
    button("y", "Y", pad::Y, &["Y"], "North"),
    button("up", "D-pad up", pad::UP, &["Up"], "DPadUp"),
    button("down", "D-pad down", pad::DOWN, &["Down"], "DPadDown"),
    button("left", "D-pad left", pad::LEFT, &["Left"], "DPadLeft"),
    button("right", "D-pad right", pad::RIGHT, &["Right"], "DPadRight"),
    button("lb", "Left bumper", pad::LEFT_BUMPER, &["Q", "PageUp"], "LeftTrigger"),
    button("rb", "Right bumper", pad::RIGHT_BUMPER, &["O", "PageDown"], "RightTrigger"),
    trigger("lt", "Left trigger", 0, &["E", "1"], "LeftTrigger2"),
    trigger("rt", "Right trigger", 1, &["U", "2"], "RightTrigger2"),
    button("start", "Start", pad::START, &["Tab", "End"], "Start"),
    button("back", "Back", pad::BACK, &["Backtick", "Delete"], "Select"),
    button("guide", "Guide", pad::GUIDE, &["Home"], "Mode"),
    stick("left-up", "Left stick up", 1, 32767, &["W"]),
    stick("left-down", "Left stick down", 1, -32767, &["S"]),
    stick("left-left", "Left stick left", 0, -32767, &["A"]),
    stick("left-right", "Left stick right", 0, 32767, &["D"]),
    button("ls", "Left stick click", pad::LEFT_STICK, &["F"], "LeftThumb"),
    stick("right-up", "Right stick up", 3, 32767, &["I"]),
    stick("right-down", "Right stick down", 3, -32767, &["K"]),
    stick("right-left", "Right stick left", 2, -32767, &["J"]),
    stick("right-right", "Right stick right", 2, 32767, &["L"]),
    button("rs", "Right stick click", pad::RIGHT_STICK, &["H"], "RightThumb"),
];

/// Keys that can stand for a control besides letters and digits: what a web
/// page calls each, and its name in the settings file. The console's window
/// keeps the function keys that are not here for itself.
const KEYS: [(&str, &str); 38] = [
    (" ", "Space"),
    ("Enter", "Enter"),
    ("Tab", "Tab"),
    ("Backspace", "Backspace"),
    ("ArrowUp", "Up"),
    ("ArrowDown", "Down"),
    ("ArrowLeft", "Left"),
    ("ArrowRight", "Right"),
    ("Insert", "Insert"),
    ("Delete", "Delete"),
    ("Home", "Home"),
    ("End", "End"),
    ("PageUp", "PageUp"),
    ("PageDown", "PageDown"),
    ("`", "Backtick"),
    (",", "Comma"),
    (".", "Period"),
    ("-", "Minus"),
    ("+", "Plus"),
    ("=", "Equals"),
    (";", "Semicolon"),
    ("'", "Quote"),
    ("/", "Slash"),
    ("\\", "Backslash"),
    ("[", "OpenBracket"),
    ("]", "CloseBracket"),
    ("ShiftLeft", "ShiftLeft"),
    ("ShiftRight", "ShiftRight"),
    ("ControlLeft", "ControlLeft"),
    ("ControlRight", "ControlRight"),
    ("AltLeft", "AltLeft"),
    ("AltRight", "AltRight"),
    ("F1", "F1"),
    ("F2", "F2"),
    ("F4", "F4"),
    ("F6", "F6"),
    ("F7", "F7"),
    ("F10", "F10"),
];

/// A gamepad's buttons in the order web pages number them: the name in the
/// settings file, and where it is. What is written on it differs by maker.
pub const BUTTONS: [(&str, &str); 17] = [
    ("South", "bottom button"),
    ("East", "right button"),
    ("West", "left button"),
    ("North", "top button"),
    ("LeftTrigger", "left bumper"),
    ("RightTrigger", "right bumper"),
    ("LeftTrigger2", "left trigger"),
    ("RightTrigger2", "right trigger"),
    ("Select", "select"),
    ("Start", "start"),
    ("LeftThumb", "left stick click"),
    ("RightThumb", "right stick click"),
    ("DPadUp", "d-pad up"),
    ("DPadDown", "d-pad down"),
    ("DPadLeft", "d-pad left"),
    ("DPadRight", "d-pad right"),
    ("Mode", "home"),
];

/// Every key that can stand for a control, by the `key` and the `code` that
/// web pages have for it.
pub fn keys() -> impl Iterator<Item = (String, String)> {
    let both = |code: &'static str| move |c: char| [(c.to_string(), c.to_string()), (format!("{code}{c}"), c.to_string())];
    let special = KEYS.into_iter().map(|(web, name)| (web.to_string(), name.to_string()));
    ('A'..='Z').flat_map(both("Key")).chain(('0'..='9').flat_map(both("Digit"))).chain(special)
}

/// What to call a key.
pub fn key_label(name: &str) -> &str {
    match name {
        "Up" => "Up arrow",
        "Down" => "Down arrow",
        "Left" => "Left arrow",
        "Right" => "Right arrow",
        "PageUp" => "Page Up",
        "PageDown" => "Page Down",
        "OpenBracket" => "[",
        "CloseBracket" => "]",
        "ShiftLeft" => "Left Shift",
        "ShiftRight" => "Right Shift",
        "ControlLeft" => "Left Ctrl",
        "ControlRight" => "Right Ctrl",
        "AltLeft" => "Left Alt",
        "AltRight" => "Right Alt",
        name => name,
    }
}

impl Control {
    pub fn by_id(id: &str) -> Option<&'static Control> {
        CONTROLS.iter().find(|c| c.id == id)
    }

    pub fn keys<'a>(&self, s: &'a Settings) -> Vec<&'a str> {
        match s.keys.get(self.id) {
            Some(names) => names.iter().map(String::as_str).collect(),
            None => self.keys.to_vec(),
        }
    }

    /// None for the sticks.
    pub fn button(&self, s: &Settings) -> Option<&'static str> {
        let usual = self.button?;
        let chosen = s.buttons.get(self.id).and_then(|n| BUTTONS.iter().find(|b| b.0 == n));
        Some(chosen.map_or(usual, |b| b.0))
    }

    /// Give a key to this control, and take it from the others.
    pub fn set_key(&self, s: &mut Settings, key: &str) -> Result<(), String> {
        if !keys().any(|k| k.1 == key) {
            return Err(format!("{key} cannot stand for a control."));
        }
        for other in CONTROLS.iter().filter(|o| o.id != self.id) {
            let left: Vec<String> = other.keys(s).into_iter().filter(|k| *k != key).map(str::to_string).collect();
            if left.len() < other.keys(s).len() {
                s.keys.insert(other.id.into(), left);
            }
        }
        s.keys.insert(self.id.into(), vec![key.into()]);
        Ok(())
    }

    /// Give a gamepad's button to this control; the one that had it takes over
    /// the button this one had.
    pub fn set_button(&self, s: &mut Settings, button: &str) -> Result<(), String> {
        let had = self.button(s).ok_or("Sticks always follow the gamepad's own.")?;
        if !BUTTONS.iter().any(|b| b.0 == button) {
            return Err(format!("{button} cannot stand for a control."));
        }
        if let Some(other) = CONTROLS.iter().find(|o| o.id != self.id && o.button(s) == Some(button)) {
            s.buttons.insert(other.id.into(), had.into());
        }
        s.buttons.insert(self.id.into(), button.into());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_control_starts_with_keys_of_its_own_that_can_be_chosen_again() {
        let s = Settings::default();
        let mut all: Vec<&str> = CONTROLS.iter().flat_map(|c| c.keys(&s)).collect();
        assert!(all.iter().all(|k| keys().any(|(_, name)| name == *k)));
        let count = all.len();
        all.sort();
        all.dedup();
        assert_eq!(all.len(), count);
    }

    #[test]
    fn a_key_given_to_one_control_leaves_the_other() {
        let mut s = Settings::default();
        let [a, b] = [&CONTROLS[0], &CONTROLS[1]];
        b.set_key(&mut s, "Space").unwrap();
        assert_eq!((a.keys(&s), b.keys(&s)), (vec!["Enter"], vec!["Space"]));
        assert!(b.set_key(&mut s, "F5").is_err(), "the console's window saves with it");
        assert_eq!(b.keys(&s), ["Space"]);
    }

    #[test]
    fn buttons_trade_places() {
        let mut s = Settings::default();
        let [a, b] = [&CONTROLS[0], &CONTROLS[1]];
        a.set_button(&mut s, "East").unwrap();
        assert_eq!((a.button(&s), b.button(&s)), (Some("East"), Some("South")));
        assert!(Control::by_id("left-up").unwrap().set_button(&mut s, "East").is_err());
    }
}
