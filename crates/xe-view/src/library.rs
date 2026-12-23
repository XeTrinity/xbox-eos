//! The page with the user's games.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Color32, Rect, RichText, Sense, Stroke, StrokeKind, TextureHandle, Ui, pos2, vec2};
use xe_boot::games::{Entry, Kind};
use xe_boot::settings::Settings;
use xe_boot::shelf::{self, Shelf};

use crate::app::Act;
use crate::job::{self, Job, Picked};
use crate::theme::{self, BAD, GROUND, INK, Icon, LINE, MUTED, PANEL, RAISED, WARN, muted, small};

pub struct Library {
    pub shelf: Shelf,
    looking: Option<Job<Shelf>>,
    picking: Option<Picked>,
    pictures: HashMap<PathBuf, Option<TextureHandle>>,
    /// The game whose trouble is explained.
    asked: Option<Entry>,
}

fn texture(ctx: &egui::Context, png: &[u8]) -> Option<TextureHandle> {
    let i = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?.into_rgba8();
    let image = egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], &i);
    Some(ctx.load_texture("cover", image, egui::TextureOptions::LINEAR))
}

impl Library {
    pub fn new(home: &Path) -> Self {
        Library { shelf: Shelf::empty(home), looking: None, picking: None, pictures: HashMap::new(), asked: None }
    }

    pub fn look(&mut self, ctx: &egui::Context, home: &Path, s: &Settings) {
        let (home, folders) = (home.to_path_buf(), s.folders.clone());
        self.looking = Some(Job::new(ctx, move || Shelf::look(&home, &folders)));
    }

    /// Take in what looking has found, on whichever page the player is.
    pub fn update(&mut self) {
        if let Some(shelf) = job::take(&mut self.looking) {
            self.shelf = shelf;
            self.pictures.clear();
        }
    }

    /// Games' pictures have changed.
    pub fn forget_pictures(&mut self) {
        self.pictures.clear();
    }

    pub fn picture(&mut self, ctx: &egui::Context, home: &Path, path: &Path) -> Option<TextureHandle> {
        let e = self.shelf.entry(path)?;
        self.pictures.entry(path.into()).or_insert_with(|| shelf::picture(home, e).and_then(|png| texture(ctx, &png))).clone()
    }

    pub fn show(&mut self, ui: &mut Ui, frame: &eframe::Frame, home: &Path, s: &mut Settings, on: bool) -> Vec<Act> {
        let mut acts = Vec::new();
        let ctx = ui.ctx().clone();
        if let Some(folders) = job::take(&mut self.picking)
            && !folders.is_empty()
        {
            s.add_folders(folders);
            acts.push(Act::Keep);
            self.look(&ctx, home, s);
        }
        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin { left: 28, right: 28, top: 22, bottom: 28 }).show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Library").font(theme::title(23.0)));
                    ui.add_space(8.0);
                    if self.looking.is_some() {
                        ui.add(egui::Spinner::new().color(INK));
                    } else if ui.button("Add a folder…").clicked() {
                        self.picking = Some(job::pick_folder(&ctx, frame, "Folder with disc images"));
                    }
                    if !s.folders.is_empty() && self.looking.is_none() && ui.button("Look again").clicked() {
                        self.look(&ctx, home, s);
                    }
                });
                ui.add_space(10.0);
                self.grid(ui, home, on, &mut acts);
                if self.shelf.entries.is_empty() && self.looking.is_none() {
                    ui.add_space(18.0);
                    ui.label(RichText::new("No disc images yet").font(theme::title(16.0)));
                    ui.label(muted(
                        "Add the folder where you keep yours, or drop an .iso on the window. An image has to be of the whole disc, \
                         with the file of its security sector (.security or .ss) next to it.",
                    ));
                }
            });
        });
        self.explain(&ctx);
        acts
    }

    fn grid(&mut self, ui: &mut Ui, home: &Path, on: bool, acts: &mut Vec<Act>) {
        const GAP: f32 = 18.0;
        let width = ui.available_width();
        let columns = ((width + GAP) / (236.0 + GAP)).floor().max(1.0);
        let tile = ((width - GAP * (columns - 1.0)) / columns).min(340.0);
        let size = vec2(tile, tile * 9.0 / 16.0 + 58.0);
        let ctx = ui.ctx().clone();
        let count = self.shelf.entries.len() + 1;
        let rows = count.div_ceil(columns as usize);
        let (all, _) = ui.allocate_exact_size(vec2(width, rows as f32 * (size.y + GAP) - GAP), Sense::hover());
        for i in 0..count {
            let (x, y) = (i % columns as usize, i / columns as usize);
            let at = Rect::from_min_size(all.min + vec2(x as f32 * (size.x + GAP), y as f32 * (size.y + GAP)), size);
            if !ui.is_rect_visible(at) {
                continue;
            }
            let Some(path) = i.checked_sub(1).map(|i| self.shelf.entries[i].path.clone()) else {
                console_tile(ui, at, on, acts);
                continue;
            };
            let picture = self.picture(&ctx, home, &path);
            let Some(e) = self.shelf.entry(&path) else { continue };
            if let Some(asked) = game_tile(ui, at, e, picture.as_ref(), on, acts) {
                self.asked = Some(asked);
            }
        }
    }

    fn explain(&mut self, ctx: &egui::Context) {
        let Some(e) = &self.asked else { return };
        let Kind::Unplayable(why) = &e.kind else { return };
        let mut close = false;
        let shown = theme::dialog(&ctx.global_style(), "why not").show(ctx, |ui| {
            ui.set_width(460.0_f32.min(ui.ctx().content_rect().width() - 60.0));
            ui.label(RichText::new(format!("{} cannot start", e.title)).font(theme::title(18.0)));
            ui.label(why);
            ui.add_space(4.0);
            ui.label(small(e.path.display().to_string()));
            ui.add_space(8.0);
            close = ui.button("Close").clicked();
        });
        if close || shown.should_close() {
            self.asked = None;
        }
    }
}

fn frame_of(ui: &Ui, at: Rect, r: &egui::Response, playable: bool) -> Rect {
    let p = ui.painter();
    let lit = r.hovered() || r.has_focus();
    p.rect_filled(at, theme::CORNER, if lit { RAISED } else { PANEL });
    p.rect_stroke(at, theme::CORNER, Stroke::new(1.0, if lit && playable { MUTED } else { LINE }), StrokeKind::Inside);
    Rect::from_min_max(at.min, pos2(at.right(), at.bottom() - 58.0)).shrink(6.0)
}

fn caption(ui: &Ui, art: Rect, title: &str, below: &str, color: Color32) {
    let (x, width) = (art.left() + 6.0, art.width() - 12.0);
    theme::paint_text(ui.painter(), pos2(x, art.bottom() + 9.0), Align2::LEFT_TOP, title, theme::bold(14.0), INK, width);
    theme::paint_text(ui.painter(), pos2(x, art.bottom() + 31.0), Align2::LEFT_TOP, below, egui::FontId::proportional(13.5), color, width);
}

/// A double click anywhere, a click on the mark in the middle, or a click that
/// is not the mouse's: Enter, or a screen reader.
fn starts(ui: &Ui, r: &egui::Response, art: Rect) -> bool {
    let on_mark = || ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| p.distance(art.center()) < 28.0);
    r.double_clicked() || r.clicked() && (!r.clicked_by(egui::PointerButton::Primary) || on_mark())
}

fn play_mark(ui: &Ui, art: Rect) {
    ui.painter().rect_filled(Rect::from_center_size(art.center(), vec2(44.0, 44.0)), theme::CORNER, INK);
    theme::icon(ui.painter(), Rect::from_center_size(art.center() + vec2(1.0, 0.0), vec2(18.0, 18.0)), Icon::Play, GROUND);
}

fn console_tile(ui: &mut Ui, at: Rect, on: bool, acts: &mut Vec<Act>) {
    let r = ui.interact(at, ui.scope_id().with("console"), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Console, without a disc"));
    let art = frame_of(ui, at, &r, true);
    ground(ui, art, Icon::Gamepad2);
    if r.hovered() || r.has_focus() {
        play_mark(ui, art);
    }
    caption(ui, art, "Console", if on { "It is on" } else { "Start it without a disc" }, MUTED);
    if starts(ui, &r, art) {
        acts.push(if on { Act::Watch } else { Act::Start(None) });
    }
}

/// Returns the game if the user wants to know why it does not start.
fn game_tile(ui: &mut Ui, at: Rect, e: &Entry, picture: Option<&TextureHandle>, on: bool, acts: &mut Vec<Act>) -> Option<Entry> {
    let r = ui.interact(at, ui.scope_id().with(&e.path), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &e.title));
    let bad = matches!(e.kind, Kind::Unplayable(_));
    let art = frame_of(ui, at, &r, !bad);
    let p = ui.painter().with_clip_rect(art);
    match picture {
        Some(t) => {
            p.rect_filled(art, 0.0, GROUND);
            let size = t.size_vec2();
            let small = size.x < 200.0;
            let k = if small { (art.height() * 0.62 / size.y).min(1.6) } else { (art.width() / size.x).max(art.height() / size.y) };
            let tint = Color32::WHITE.gamma_multiply(if bad { 0.35 } else { 1.0 });
            p.image(t.id(), Rect::from_center_size(art.center(), size * k), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
        }
        None => ground(ui, art, Icon::Disc3),
    }
    let disc = e.disc.map(|[n, of]| format!("Disc {n} of {of}"));
    let size = theme::bytes(e.bytes);
    let below = match (&e.kind, disc) {
        (Kind::Unplayable(_), _) => "Cannot start: why?".to_string(),
        (Kind::Data, _) => format!("Data disc, {size}"),
        (_, Some(disc)) => format!("{disc}, {size}"),
        _ => size,
    };
    caption(ui, art, &e.title, &below, if bad { BAD } else { MUTED });
    if bad {
        let spot = Rect::from_min_size(art.right_top() + vec2(-34.0, 8.0), vec2(26.0, 26.0));
        theme::icon(&p, spot.shrink(4.0), Icon::TriangleAlert, WARN);
    } else if r.hovered() || r.has_focus() {
        play_mark(ui, art);
    }
    let mut asked = None;
    r.context_menu(|ui| {
        theme::menu_rows(ui, 180.0);
        if bad {
            if ui.button("Why it cannot start").clicked() {
                asked = Some(e.clone());
                ui.close();
            }
        } else {
            if ui.button(if on { "Restart the console with it" } else { "Start" }).clicked() {
                acts.push(Act::Start(Some(e.path.clone())));
                ui.close();
            }
            if on && ui.button("Put it in the drive").clicked() {
                acts.push(Act::Insert(e.path.clone()));
                ui.close();
            }
        }
        if ui.button("Show the file").clicked() {
            shelf::reveal(&e.path);
            ui.close();
        }
    });
    if bad && r.clicked() {
        asked = Some(e.clone());
    } else if !bad && starts(ui, &r, art) {
        acts.push(if on { Act::Insert(e.path.clone()) } else { Act::Start(Some(e.path.clone())) });
    }
    let r = if e.title.len() > 24 { r.on_hover_text(&e.title) } else { r };
    drop(r);
    asked
}

/// What stands where a picture would be.
fn ground(ui: &Ui, art: Rect, icon: Icon) {
    ui.painter().rect_filled(art, 0.0, GROUND);
    theme::icon(ui.painter(), Rect::from_center_size(art.center(), vec2(32.0, 32.0)), icon, Color32::from_rgb(0x4A, 0x4A, 0x4A));
}
