//! The settings page.

use std::path::Path;

use eframe::egui::{self, RichText, Ui, vec2};
use gilrs::Button;

use crate::app::Act;
use crate::input::{self, CONTROLS, Control, Controls, Input, RESERVED};
use crate::job::{self, Picked};
use crate::pad_view;
use xe_boot::settings::{Accent, Settings};
use crate::sound::Sound;
use crate::theme::{self, Icon, MUTED, INK, muted, small};

#[derive(Default)]
pub struct Page {
    /// The control that is waiting for a key or a button.
    asking: Option<usize>,
    picking: Option<Picked>,
    /// A colour is being mixed, and kept once the mouse lets go.
    mixing: bool,
}

pub struct World<'a> {
    pub home: &'a Path,
    pub settings: &'a mut Settings,
    pub sound: &'a mut Sound,
    pub input: &'a Input,
    /// What is held now.
    pub controls: &'a Controls,
    /// The graphics card, if there is one that can be used.
    pub card: Option<&'a str>,
    pub on: bool,
}

const GROUPS: [(&str, &[&str]); 5] = [
    ("Buttons", &["a", "b", "x", "y", "start", "back", "guide"]),
    ("Shoulders", &["lb", "rb", "lt", "rt"]),
    ("D-pad", &["up", "down", "left", "right"]),
    ("Left stick", &["left-up", "left-down", "left-left", "left-right", "ls"]),
    ("Right stick", &["right-up", "right-down", "right-left", "right-right", "rs"]),
];

fn key_names(c: &Control, s: &Settings) -> String {
    let names: Vec<&str> = c.keys(s).into_iter().map(input::key_name).collect();
    if names.is_empty() { "no key".into() } else { names.join(" or ") }
}

fn button_text(c: &Control, input: &Input, s: &Settings) -> &'static str {
    input.button(c, s).map_or("the stick", input::button_name)
}

fn section(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    ui.add_space(14.0);
    ui.label(RichText::new(title).font(theme::title(16.0)));
    ui.add_space(2.0);
    theme::sheet(ui, add);
}

/// A switch with what it means below it.
fn switch(ui: &mut Ui, on: &mut bool, name: &str, what: &str) -> bool {
    let changed = ui.checkbox(on, name).changed();
    ui.indent(name, |ui| ui.label(small(what)));
    ui.add_space(4.0);
    changed
}

impl Page {
    /// Nothing is waited for any more, as when another page is opened.
    pub fn leave(&mut self) {
        self.asking = None;
    }

    pub fn show(&mut self, ui: &mut Ui, frame: &eframe::Frame, w: World) -> Vec<Act> {
        let mut acts = Vec::new();
        let ctx = ui.ctx().clone();
        let s = w.settings;
        if self.listen(&ctx, s, w.input.pressed) {
            acts.push(Act::Keep);
        }
        if let Some(folders) = job::take(&mut self.picking).filter(|f| !f.is_empty()) {
            s.add_folders(folders);
            acts.extend([Act::Keep, Act::LookAgain]);
        }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin { left: 28, right: 28, top: 22, bottom: 40 }).show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(900.0));
                ui.label(RichText::new("Settings").font(theme::title(23.0)));
                section(ui, "Accent colour", |ui| {
                    if self.accent(ui, s) {
                        acts.push(Act::Keep);
                    }
                });
                section(ui, "Controller", |ui| {
                    if self.controller(ui, s, w.input, w.controls) {
                        acts.push(Act::Keep);
                    }
                });
                section(ui, "Sound", |ui| {
                    ui.horizontal(|ui| {
                        let l = ui.label("Volume");
                        ui.spacing_mut().slider_width = 220.0;
                        let slider = egui::Slider::new(&mut w.sound.volume, 0.0..=1.0).show_value(false).trailing_fill(true);
                        let r = ui.add_enabled(!w.sound.mute, slider).labelled_by(l.id);
                        if r.drag_stopped() || r.lost_focus() {
                            acts.push(Act::Keep);
                        }
                        ui.label(muted(format!("{:.0} %", w.sound.volume * 100.0)));
                    });
                    if ui.checkbox(&mut w.sound.mute, "No sound").changed() {
                        acts.push(Act::Keep);
                    }
                    if let Some(t) = &w.sound.trouble {
                        ui.label(RichText::new(format!("There is no sound: {t}")).color(theme::BAD));
                    }
                });
                section(ui, "Picture", |ui| {
                    let mut changed = ui.checkbox(&mut s.fullscreen, "Full screen when the console starts").changed();
                    ui.add_space(6.0);
                    ui.label("What draws the picture");
                    let card = w.card.map_or("Graphics card (none can be used)".into(), |c| format!("Graphics card ({c})"));
                    ui.add_enabled_ui(w.card.is_some(), |ui| changed |= ui.radio_value(&mut s.software, false, card).changed());
                    changed |= ui.radio_value(&mut s.software, true, "Processor: exact, but far too slow to play").changed();
                    if changed {
                        acts.push(Act::Keep);
                    }
                    next_start(ui, w.on);
                });
                section(ui, "Games", |ui| {
                    ui.label("Folders that the library shows");
                    let mut gone = None;
                    for f in &s.folders {
                        ui.horizontal(|ui| {
                            theme::glyph(ui, Icon::Folder, 18.0, MUTED);
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                let r = ui.link(RichText::new("Remove").size(13.0)).on_hover_text("Off the list only: nothing is deleted");
                                if r.clicked() {
                                    gone = Some(f.clone());
                                }
                                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| theme::clipped(ui, f.display().to_string()));
                            });
                        });
                    }
                    if let Some(f) = gone {
                        s.folders.retain(|g| *g != f);
                        acts.extend([Act::Keep, Act::LookAgain]);
                    }
                    if ui.button("Add a folder…").clicked() {
                        self.picking = Some(job::pick_folder(&ctx, frame, "Folder with disc images"));
                    }
                });
                section(ui, "Emulation", |ui| {
                    let what = "Runs the console's processors side by side. Turn this off if a game misbehaves; it is slower then.";
                    let mut changed = switch(ui, &mut s.parallel, "Use several processor cores", what);
                    let what = "For people who work on xbox-eos. The console stops at the first part of its hardware that is missing here.";
                    changed |= switch(ui, &mut s.strict, "Stop at hardware that is not emulated", what);
                    if changed {
                        acts.push(Act::Keep);
                    }
                    next_start(ui, w.on);
                });
                section(ui, "Where your files are", |ui| {
                    theme::clipped(ui, w.home.display().to_string());
                    ui.label(small(
                        "Your console, hard drives, quick saves and these settings are kept there. To carry xbox-eos on a stick, make a \
                         folder called user next to the program and move everything in there: it is used instead.",
                    ));
                    if ui.button("Open the folder").clicked() {
                        acts.push(Act::Open(w.home.to_path_buf()));
                    }
                });
            });
        });
        acts
    }

    fn accent(&mut self, ui: &mut Ui, s: &mut Settings) -> bool {
        let before = s.accent;
        ui.horizontal(|ui| {
            for (name, a) in Accent::ALL {
                let (rect, r) = ui.allocate_exact_size(vec2(28.0, 28.0), egui::Sense::click());
                let chosen = s.accent == a;
                r.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, chosen, name));
                let [red, green, blue] = a.0;
                ui.painter().rect_filled(rect.shrink(4.0), theme::CORNER, egui::Color32::from_rgb(red, green, blue));
                if chosen || r.hovered() || r.has_focus() {
                    let edge = egui::Stroke::new(1.5, if chosen { INK } else { MUTED });
                    ui.painter().rect_stroke(rect, theme::CORNER, edge, egui::StrokeKind::Inside);
                }
                if r.on_hover_text(name).clicked() {
                    s.accent = a;
                }
            }
            ui.add_space(8.0);
            let l = ui.label("Your own");
            ui.color_edit_button_srgb(&mut s.accent.0).labelled_by(l.id);
        });
        if s.accent != before {
            theme::set_accent(ui.ctx(), s.accent);
            self.mixing = true;
        }
        let settled = self.mixing && !ui.input(|i| i.pointer.any_down());
        self.mixing &= !settled;
        settled
    }

    /// Take the key or button that was asked for. Returns whether something
    /// changed.
    fn listen(&mut self, ctx: &egui::Context, s: &mut Settings, button: Option<Button>) -> bool {
        let Some(control) = self.asking.map(|i| &CONTROLS[i]) else { return false };
        // Otherwise Enter and Space press the button that has the focus.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        let key = ctx.input(|i| i.events.iter().find_map(|e| match e {
            egui::Event::Key { key, pressed: true, repeat: false, .. } => Some(*key),
            _ => None,
        }));
        match (key, button) {
            (Some(egui::Key::Escape), _) => self.asking = None,
            (Some(k), _) if !RESERVED.contains(&k) => {
                input::set_key(s, control, k);
                self.asking = None;
                return true;
            }
            (_, Some(b)) if control.button.is_some() => {
                input::set_button(s, control, b);
                self.asking = None;
                return true;
            }
            _ => {}
        }
        false
    }

    fn controller(&mut self, ui: &mut Ui, s: &mut Settings, input: &Input, now: &Controls) -> bool {
        let mut picked = None;
        let mut changed = false;
        ui.horizontal_wrapped(|ui| {
            theme::glyph(ui, Icon::Gamepad2, 22.0, INK);
            match input.gamepad() {
                Some(name) => ui.label(format!("{name}, and the keyboard")),
                None => ui.label("The keyboard. A gamepad works as soon as it is plugged in."),
            };
        });
        ui.vertical_centered(|ui| {
            picked = pad_view::show(ui, now, self.asking, |c| match c.button {
                Some(_) => format!("{}: {}, or {}", c.name, key_names(c, s), button_text(c, input, s)),
                None => format!("{}: {}", c.name, key_names(c, s)),
            });
            let text = match self.asking.map(|i| &CONTROLS[i]) {
                Some(c) if c.button.is_some() => format!("Press a key or a gamepad button for {}. Esc leaves it as it was.", c.name),
                Some(c) => format!("Press a key for {}. Esc leaves it as it was.", c.name),
                None => "Try your controller or keys here. Click a part to change it.".into(),
            };
            ui.label(RichText::new(text).color(if self.asking.is_some() { INK } else { MUTED }));
        });
        ui.add_space(6.0);
        let columns = ((ui.available_width() + 20.0) / 290.0).floor().clamp(1.0, 3.0) as usize;
        ui.columns(columns, |columns| {
            let count = columns.len();
            for (g, (name, ids)) in GROUPS.iter().enumerate() {
                // Buttons and shoulders share the first of three columns.
                let ui = &mut columns[if count == 3 { [0, 1, 1, 2, 2][g] } else { g * count / GROUPS.len() }];
                ui.add_space(6.0);
                ui.label(RichText::new(*name).font(theme::bold(14.0)));
                for id in *ids {
                    let i = CONTROLS.iter().position(|c| c.id == *id).unwrap();
                    if self.row(ui, i, s, input) {
                        picked = Some(i);
                    }
                }
            }
        });
        if picked.is_some() {
            self.asking = if self.asking == picked { None } else { picked };
        }
        if !(s.keys.is_empty() && s.buttons.is_empty()) {
            ui.add_space(8.0);
            if ui.button("Put all controls back").clicked() {
                s.keys.clear();
                s.buttons.clear();
                changed = true;
            }
        }
        changed
    }

    fn row(&self, ui: &mut Ui, i: usize, s: &Settings, input: &Input) -> bool {
        let c = &CONTROLS[i];
        let asked = self.asking == Some(i);
        let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 27.0), egui::Sense::click());
        let mut keys = key_names(c, s);
        if input.gamepad().is_some() && c.button.is_some() {
            keys = format!("{keys}, {}", button_text(c, input, s));
        }
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{}: {keys}", c.name)));
        let p = ui.painter();
        if asked || r.hovered() || r.has_focus() {
            p.rect_filled(rect.expand2(vec2(6.0, 0.0)), 5.0, theme::RAISED);
        }
        // The group says which stick it is.
        let name = c.name.strip_prefix("Left stick ").or(c.name.strip_prefix("Right stick ")).or(c.name.strip_prefix("D-pad ")).unwrap_or(c.name);
        let mut name = name.to_string();
        name[..1].make_ascii_uppercase();
        let (x, y, w) = (rect.left(), rect.center().y, rect.width());
        theme::paint_text(p, egui::pos2(x, y), egui::Align2::LEFT_CENTER, &name, egui::FontId::proportional(15.0), theme::INK, w * 0.42);
        let (text, color) = if asked { ("press…".into(), INK) } else { (keys, MUTED) };
        theme::paint_text(p, egui::pos2(x + w * 0.44, y), egui::Align2::LEFT_CENTER, &text, egui::FontId::proportional(14.0), color, w * 0.56);
        r.clicked()
    }
}

fn next_start(ui: &mut Ui, on: bool) {
    if on {
        ui.label(small("Changes here take effect when the console starts next."));
    }
}
