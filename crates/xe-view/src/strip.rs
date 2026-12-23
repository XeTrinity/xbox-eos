//! The console at the foot of the window: its power button, disc slot,
//! drive and controller, and what can be done with it.

use eframe::egui::{self, Align2, Rect, RichText, Sense, Ui, pos2, vec2};

use crate::app::{Act, Page};
use crate::console::Console;
use crate::sound::Sound;
use crate::theme::{self, BAD, Icon, INK, LINE, MUTED, NIGHT, PANEL, RAISED, SUN, small};
use crate::worker::RunState;

pub const HEIGHT: f32 = 76.0;

pub struct Facts<'a> {
    pub console: &'a Console,
    /// The disc that is in, or goes in when the console starts.
    pub disc: Option<&'a str>,
    pub drive: Option<&'a str>,
    pub gamepad: Option<&'a str>,
    /// Whether the picture is what the window shows now.
    pub watching: bool,
    pub ready: bool,
    pub fullscreen: bool,
}

pub fn show(ui: &mut Ui, f: &Facts, sound: &mut Sound) -> Vec<Act> {
    let mut acts = Vec::new();
    let c = f.console;
    let rect = ui.max_rect();
    let light = ui.ctx().animate_value_with_time(
        egui::Id::unique("console light"),
        match (c.on(), c.trouble().is_some(), c.running()) {
            (false, ..) | (_, true, _) => 0.0,
            (.., true) => 1.0,
            _ => 0.45,
        },
        0.7,
    );
    ui.painter().rect_filled(rect, 0.0, if f.watching { NIGHT.gamma_multiply(0.94) } else { PANEL });
    theme::horizon(ui.painter(), Rect::from_min_size(rect.min, vec2(rect.width(), 2.0)), light);

    let wide = rect.width() > 1080.0;
    let inner = rect.shrink2(vec2(18.0, 0.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
        power(ui, f, light, &mut acts);
        ui.add_space(4.0);
        let tools = if f.watching { 268.0 } else { 188.0 } + if wide { 116.0 } else { 0.0 };
        let left = ui.available_width() - tools;
        let slot = (left * 0.5).clamp(150.0, 300.0);
        state(ui, f, (left - slot - 24.0).max(60.0));
        disc_slot(ui, f, slot, &mut acts);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            controls(ui, f, sound, wide, &mut acts);
        });
    });
    acts
}

fn power(ui: &mut Ui, f: &Facts, light: f32, acts: &mut Vec<Act>) {
    let on = f.console.on();
    let name = if on { "Turn the console off" } else { "Turn the console on" };
    let can = on || f.ready;
    let (rect, r) = ui.allocate_exact_size(vec2(48.0, 48.0), if can { Sense::click() } else { Sense::hover() });
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, can, name));
    let p = ui.painter();
    p.circle_filled(rect.center(), 24.0, if r.hovered() && can { LINE } else { RAISED });
    if light > 0.0 {
        p.circle_stroke(rect.center(), 23.0, egui::Stroke::new(2.0, SUN.gamma_multiply(light)));
    }
    theme::icon(p, rect.shrink(12.0), Icon::Power, if on { SUN } else if can { INK } else { MUTED });
    if r.clicked() {
        acts.push(if on { Act::AskStop } else { Act::StartTray });
    }
    r.on_hover_text(name);
}

fn state(ui: &mut Ui, f: &Facts, width: f32) {
    let c = f.console;
    let (word, color) = if c.trouble().is_some() {
        ("Stopped by a problem".to_string(), BAD)
    } else if !c.on() {
        (if f.ready { "Off".into() } else { "Not set up yet".into() }, MUTED)
    } else {
        match c.snap.state {
            RunState::Paused => ("Paused".into(), SUN),
            RunState::Running if c.has_picture() => (format!("{:.0}% speed", 100.0 * c.snap.speed), MUTED),
            _ => ("Starting…".into(), SUN),
        }
    };
    let (rect, r) = ui.allocate_exact_size(vec2(width, 44.0), Sense::hover());
    let p = ui.painter();
    theme::paint_text(p, pos2(rect.left(), rect.top() + 2.0), Align2::LEFT_TOP, "Console", theme::bold(16.0), INK, width);
    theme::paint_text(p, pos2(rect.left(), rect.top() + 23.0), Align2::LEFT_TOP, &word, egui::FontId::proportional(14.0), color, width);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("Console: {word}")));
}

fn disc_slot(ui: &mut Ui, f: &Facts, width: f32, acts: &mut Vec<Act>) {
    let (rect, r) = ui.allocate_exact_size(vec2(width, 40.0), Sense::click());
    let open = f.console.on() && f.console.snap.drives.tray_open;
    let p = ui.painter();
    p.rect_filled(rect, 8.0, if r.hovered() { LINE } else { RAISED });
    // The mouth of the drive.
    let mouth = Rect::from_min_size(pos2(rect.left() + 12.0, rect.bottom() - 6.0), vec2(rect.width() - 24.0, 2.0));
    p.rect_filled(mouth, 1.0, if open { SUN } else { NIGHT });
    let text = match (open, f.disc) {
        (true, _) => "Tray open",
        (_, Some(d)) => d,
        _ => "No disc",
    };
    theme::icon(p, Rect::from_center_size(pos2(rect.left() + 22.0, rect.center().y - 2.0), vec2(20.0, 20.0)), Icon::Disc, if f.disc.is_some() { SUN } else { MUTED });
    let color = if f.disc.is_some() { INK } else { MUTED };
    theme::paint_text(p, pos2(rect.left() + 42.0, rect.center().y - 2.0), Align2::LEFT_CENTER, text, egui::FontId::proportional(15.0), color, width - 54.0);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Disc drive: {text}")));
    egui::Popup::menu(&r).show(|ui| {
        ui.set_min_width(210.0);
        if let Some(d) = f.disc {
            ui.label(small(d));
        }
        if ui.button("Choose a disc image…").clicked() {
            acts.push(Act::PickDisc);
        }
        if ui.add_enabled(f.disc.is_some(), egui::Button::new("Take the disc out")).clicked() {
            acts.push(Act::TakeOut);
        }
        if f.console.on() && ui.button(if open { "Close the tray" } else { "Press the eject button" }).clicked() {
            acts.push(Act::Eject);
        }
    });
}

fn controls(ui: &mut Ui, f: &Facts, sound: &mut Sound, wide: bool, acts: &mut Vec<Act>) {
    let c = f.console;
    let on = c.on();
    if f.watching {
        let r = theme::tool(ui, Icon::Full, if f.fullscreen { "Leave full screen (F11)" } else { "Full screen (F11)" }, true);
        if r.clicked() {
            acts.push(Act::Fullscreen);
        }
    }
    let r = theme::tool(ui, Icon::More, "More", true);
    egui::Popup::menu(&r).show(|ui| {
        ui.set_min_width(230.0);
        let go = |ui: &mut Ui, enabled: bool, text: &str, key: &str| {
            ui.add_enabled(enabled, egui::Button::new(text).shortcut_text(RichText::new(key).color(MUTED))).clicked()
        };
        let alive = on && c.trouble().is_none();
        for (enabled, text, key, act) in [
            (alive, "Quick save", "F5", Act::Save),
            (on, "Quick load", "F9", Act::Load),
            (on, "Restart the console", "", Act::AskRestart),
            (c.has_picture(), "Use this picture in the library", "", Act::Cover),
        ] {
            if go(ui, enabled, text, key) {
                acts.push(act);
            }
        }
        ui.separator();
        ui.label(small(format!("Hard drive: {}", f.drive.unwrap_or("none"))));
        ui.label(small(format!("Controller: {}", f.gamepad.unwrap_or("the keyboard"))));
        ui.separator();
        if go(ui, on, "Developer view", "F12") {
            acts.push(Act::Developer);
        }
        if f.watching && go(ui, true, "Back to the library", "Esc") {
            acts.push(Act::Go(Page::Library));
        }
    });
    if wide {
        ui.spacing_mut().slider_width = 92.0;
        let slider = egui::Slider::new(&mut sound.volume, 0.0..=1.0).show_value(false).trailing_fill(true);
        if ui.add_enabled(!sound.mute, slider).on_hover_text("Volume").drag_stopped() {
            acts.push(Act::Keep);
        }
        ui.add_space(4.0);
    }
    let hover = match (&sound.trouble, sound.mute) {
        (Some(e), _) => format!("No sound: {e}"),
        (_, true) => "Turn the sound on".into(),
        _ => "Turn the sound off".into(),
    };
    if theme::tool(ui, if sound.mute || sound.trouble.is_some() { Icon::Silent } else { Icon::Sound }, &hover, true).clicked() {
        sound.mute ^= true;
        acts.push(Act::Keep);
    }
    let alive = on && c.trouble().is_none();
    if f.watching {
        if theme::tool(ui, Icon::Save, "Quick save (F5)", alive).clicked() {
            acts.push(Act::Save);
        }
    } else if on && theme::tool(ui, Icon::Full, "Back to the picture", true).clicked() {
        acts.push(Act::Watch);
    }
    let (icon, name) = if c.snap.state == RunState::Paused { (Icon::Play, "Go on (F8)") } else { (Icon::Pause, "Pause (F8)") };
    if theme::tool(ui, icon, name, alive).clicked() {
        acts.push(Act::TogglePause);
    }
}
