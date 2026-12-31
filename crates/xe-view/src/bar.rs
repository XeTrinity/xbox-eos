//! The console's bar: what is in it, how it does, and everything that can be
//! done with it.

use std::path::PathBuf;

use eframe::egui::{self, Align2, Color32, Rect, RichText, Sense, Ui, pos2, vec2};
use xe_boot::drives::{USB_DRIVES, name as drive_name};

use crate::app::Act;
use crate::console::Console;
use crate::sound::Sound;
use crate::theme::{self, BAD, GOOD, GROUND, INK, Icon, LINE, MUTED, WARN};
use crate::worker::RunState;

pub const HEIGHT: f32 = 44.0;

pub struct Facts<'a> {
    pub console: &'a Console,
    pub disc: Option<&'a str>,
    /// The hard drive.
    pub hard: Option<&'a str>,
    /// The USB drives in the console, those that its dashboard cannot read, and those that
    /// could go in.
    pub usb: &'a [PathBuf],
    pub left_out: &'a [PathBuf],
    pub spare: &'a [PathBuf],
    pub gamepad: Option<&'a str>,
    pub fullscreen: bool,
    /// Only such a console has something to start with the eject button.
    pub from_nand: bool,
}

pub fn show(ui: &mut Ui, f: &Facts, sound: &mut Sound) -> Vec<Act> {
    let mut acts = Vec::new();
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, GROUND);
    ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, egui::Stroke::new(1.0, LINE));
    let inner = rect.shrink2(vec2(8.0, 0.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        tools(ui, f, sound, rect.width() > 900.0, &mut acts);
        let left = Rect::from_min_max(inner.min, pos2(ui.min_rect().left() - 12.0, inner.bottom()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(left).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| state(ui, f));
    });
    acts
}

/// A line between groups of buttons.
fn divide(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(vec2(13.0, 16.0), Sense::hover());
    ui.painter().vline(r.center().x, r.y_range(), egui::Stroke::new(1.0, LINE));
}

fn state(ui: &mut Ui, f: &Facts) {
    let c = f.console;
    let (word, color): (String, Color32) = match c.snap.state {
        _ if c.trouble().is_some() => ("Stopped".into(), BAD),
        RunState::Paused => ("Paused".into(), WARN),
        RunState::Running if c.has_picture() => (format!("{:.0}%", 100.0 * c.snap.speed), GOOD),
        _ => ("Starting".into(), WARN),
    };
    let (rect, r) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
    let (p, y) = (ui.painter(), rect.center().y);
    p.rect_filled(Rect::from_center_size(pos2(rect.left() + 12.0, y), vec2(7.0, 7.0)), 0.0, color);
    let title = f.disc.unwrap_or("Console");
    let end = theme::paint_text(p, pos2(rect.left() + 26.0, y), Align2::LEFT_CENTER, title, theme::bold(14.0), INK, rect.width() - 110.0);
    theme::paint_text(p, pos2(end.right() + 10.0, y), Align2::LEFT_CENTER, &word, egui::FontId::proportional(13.0), MUTED, 90.0);
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{title}: {word}")));
}

fn tool(ui: &mut Ui, acts: &mut Vec<Act>, icon: Icon, name: &str, enabled: bool, act: Act) {
    if theme::tool(ui, icon, name, enabled).clicked() {
        acts.push(act);
    }
}

/// From the right to the left.
fn tools(ui: &mut Ui, f: &Facts, sound: &mut Sound, wide: bool, acts: &mut Vec<Act>) {
    let c = f.console;
    let alive = c.trouble().is_none();

    tool(ui, acts, Icon::Power, "Turn the console off", true, Act::AskStop);
    divide(ui);
    more(ui, f, acts);
    let (icon, name) = if f.fullscreen { (Icon::Minimize, "Leave full screen (F11)") } else { (Icon::Maximize, "Full screen (F11)") };
    tool(ui, acts, icon, name, true, Act::Fullscreen);
    tool(ui, acts, Icon::Gauge, "Performance (F3)", true, Act::Stats);
    divide(ui);
    if wide {
        ui.add_space(4.0);
        if volume(ui, sound) {
            acts.push(Act::Keep);
        }
        ui.add_space(4.0);
    }
    let hover = match (&sound.trouble, sound.mute) {
        (Some(e), _) => format!("No sound: {e}"),
        (_, true) => "Turn the sound on".into(),
        _ => "Turn the sound off".into(),
    };
    if theme::tool(ui, if sound.mute || sound.trouble.is_some() { Icon::VolumeX } else { Icon::Volume2 }, &hover, true).clicked() {
        sound.mute ^= true;
        acts.push(Act::Keep);
    }
    drives(ui, f, acts);
    disc(ui, f, acts);
    divide(ui);
    tool(ui, acts, Icon::History, "Quick load (F9)", true, Act::Load);
    tool(ui, acts, Icon::Save, "Quick save (F5)", alive, Act::Save);
    divide(ui);
    tool(ui, acts, Icon::RotateCcw, "Restart the console", true, Act::AskRestart);
    let paused = c.snap.state == RunState::Paused;
    tool(
        ui,
        acts,
        if paused { Icon::Play } else { Icon::Pause },
        if paused { "Go on (F8)" } else { "Pause (F8)" },
        alive,
        Act::TogglePause,
    );
}

/// Returns whether the user has settled on another volume.
fn volume(ui: &mut Ui, sound: &mut Sound) -> bool {
    ui.scope(|ui| {
        ui.spacing_mut().slider_width = 76.0;
        ui.spacing_mut().slider_rail_height = 3.0;
        ui.spacing_mut().interact_size.y = 22.0;
        let v = ui.visuals_mut();
        v.selection.bg_fill = theme::accent();
        v.widgets.inactive.bg_fill = LINE;
        v.widgets.hovered.bg_fill = INK;
        v.widgets.active.bg_fill = INK;
        let shape = egui::style::HandleShape::Rect { aspect_ratio: 0.5 };
        let slider = egui::Slider::new(&mut sound.volume, 0.0..=1.0).show_value(false).trailing_fill(true).handle_shape(shape);
        ui.add_enabled(!sound.mute, slider).on_hover_text("Volume").drag_stopped()
    })
    .inner
}

fn more(ui: &mut Ui, f: &Facts, acts: &mut Vec<Act>) {
    let r = theme::tool(ui, Icon::Ellipsis, "More", true);
    egui::Popup::menu(&r).show(|ui| {
        theme::menu_rows(ui, 260.0);
        theme::menu_note(ui, Icon::Gamepad2, f.gamepad.unwrap_or("Keyboard"));
        ui.separator();
        for (enabled, text, key, act) in [
            (f.console.has_picture(), "Use this picture in the library", "", Act::Cover),
            (f.from_nand, "Restart with the eject button", "", Act::AskRestartByEject),
            (true, "Record the last 10 seconds", "Shift+F3", Act::Record),
            (true, "Developer view", "F12", Act::Developer),
        ] {
            if ui.add_enabled(enabled, egui::Button::new(text).shortcut_text(RichText::new(key).color(MUTED))).clicked() {
                acts.push(act);
            }
        }
    });
}

fn drives(ui: &mut Ui, f: &Facts, acts: &mut Vec<Act>) {
    let r = theme::tool(ui, Icon::Usb, "Drives", true);
    if r.clicked() {
        acts.push(Act::LookForDrives);
    }
    egui::Popup::menu(&r).show(|ui| {
        theme::menu_rows(ui, 280.0);
        theme::menu_note(ui, Icon::HardDrive, f.hard.unwrap_or("No hard drive"));
        theme::menu_note(ui, Icon::Power, "Turn the console off to change that");
        ui.separator();
        let inside = f.usb.iter().map(|d| (d, "As if you pulled it out"));
        let left_out = f.left_out.iter().map(|d| (d, "Left out, as this dashboard cannot read it"));
        for (d, hover) in inside.chain(left_out) {
            if ui.button(format!("Disconnect {}", drive_name(d))).on_hover_text(hover).clicked() {
                acts.push(Act::Disconnect(d.clone()));
            }
        }
        let room = f.usb.len() + f.left_out.len() < USB_DRIVES;
        for d in f.spare.iter().filter(|d| !f.usb.contains(d) && !f.left_out.contains(d)) {
            if ui.add_enabled(room, egui::Button::new(format!("Connect {}", drive_name(d)))).clicked() {
                acts.push(Act::Connect(d.clone()));
            }
        }
        if ui.add_enabled(room, egui::Button::new("Connect another USB drive…")).clicked() {
            acts.push(Act::PickDrive);
        }
    });
}

fn disc(ui: &mut Ui, f: &Facts, acts: &mut Vec<Act>) {
    let open = f.console.snap.drives.tray_open;
    let r = theme::tool(ui, Icon::Disc3, "Disc", true);
    if open {
        ui.painter().hline(r.rect.shrink(8.0).x_range(), r.rect.bottom() - 3.0, egui::Stroke::new(2.0, WARN));
    }
    egui::Popup::menu(&r).show(|ui| {
        theme::menu_rows(ui, 220.0);
        theme::menu_note(ui, Icon::Disc3, if open { "The tray is open" } else { f.disc.unwrap_or("No disc") });
        ui.separator();
        if ui.button("Change the disc…").clicked() {
            acts.push(Act::PickDisc);
        }
        if ui.add_enabled(f.disc.is_some(), egui::Button::new("Take the disc out")).clicked() {
            acts.push(Act::TakeOut);
        }
        if ui.button(if open { "Close the tray" } else { "Open the tray" }).clicked() {
            acts.push(Act::Eject);
        }
    });
}
