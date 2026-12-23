//! The games the user has as disc images.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Color32, Rect, RichText, Sense, Stroke, StrokeKind, TextureHandle, Ui, pos2, vec2};
use xe_boot::games::{self, Entry, Kind};

use crate::app::Act;
use crate::job::{self, Job, Picked};
use crate::settings::Settings;
use crate::theme::{self, BAD, EMBER, INK, Icon, MUTED, NIGHT, PANEL, RAISED, SUN, muted, small};

const FOLDERS_DEEP: usize = 4;

#[derive(Default)]
pub struct Library {
    pub entries: Vec<Entry>,
    looking: Option<Job<Vec<Entry>>>,
    picking: Option<Picked>,
    pictures: HashMap<PathBuf, Option<TextureHandle>>,
    /// Names of games by their number, learned while they ran.
    names: BTreeMap<String, String>,
    /// The game whose trouble is explained.
    asked: Option<Entry>,
}

fn key(e: &Entry) -> String {
    e.title_id.map_or_else(|| e.title.replace(|c: char| !c.is_alphanumeric(), "-"), |id| format!("{id:08X}"))
}

/// Where the picture a player took of a game is kept.
pub fn cover_file(home: &Path, e: &Entry) -> PathBuf {
    home.join("covers").join(key(e) + ".png")
}

/// Where the picture a game has for itself is kept.
fn own_file(home: &Path, key: &str) -> PathBuf {
    home.join("covers").join(format!("{key}-own.png"))
}

fn texture(ctx: &egui::Context, png: &[u8]) -> Option<TextureHandle> {
    let i = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?.into_rgba8();
    let image = egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], &i);
    Some(ctx.load_texture("cover", image, egui::TextureOptions::LINEAR))
}

impl Library {
    pub fn look(&mut self, ctx: &egui::Context, home: &Path, s: &Settings) {
        let names = std::fs::read_to_string(home.join("covers/names.toml"));
        self.names = names.ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default();
        let folders: Vec<PathBuf> = std::iter::once(home.to_path_buf()).chain(s.folders.iter().cloned()).collect();
        self.looking = Some(Job::new(ctx, move || {
            let mut paths: Vec<PathBuf> = folders.iter().flat_map(|f| games::images(f, FOLDERS_DEEP)).collect();
            paths.sort();
            paths.dedup();
            let mut all: Vec<Entry> = paths.iter().map(|p| Entry::read(p).unwrap_or_else(|e| games::unreadable(p, &e))).collect();
            all.sort_by_key(|e| (!e.playable(), e.title.to_lowercase()));
            all
        }));
    }

    /// Take in what looking has found, on whichever page the player is.
    pub fn update(&mut self) {
        if let Some(entries) = job::take(&mut self.looking) {
            self.entries = entries;
            self.name();
            self.pictures.clear();
        }
    }

    pub fn entry(&self, path: &Path) -> Option<&Entry> {
        self.entries.iter().find(|e| e.path == path)
    }

    fn name(&mut self) {
        for e in self.entries.iter_mut().filter(|e| e.guessed) {
            if let Some(n) = self.names.get(&key(e)) {
                e.title = n.clone();
            }
        }
    }

    /// The number of a game that only its file has given a name so far.
    pub fn nameless(&self, path: &Path) -> Option<u32> {
        self.entry(path).filter(|e| e.guessed && !self.names.contains_key(&key(e)))?.title_id
    }

    /// Keep what a running game has said about itself.
    pub fn learn(&mut self, home: &Path, id: u32, name: String, picture: &[u8]) -> Result<(), String> {
        let id = format!("{id:08X}");
        let folder = home.join("covers");
        self.names.insert(id.clone(), name);
        self.name();
        let mine: Vec<PathBuf> = self.entries.iter().filter(|e| key(e) == id).map(|e| e.path.clone()).collect();
        mine.iter().for_each(|p| self.forget_picture(p));
        let names = toml::to_string(&self.names).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&folder)
            .and_then(|()| std::fs::write(folder.join("names.toml"), names))
            .and_then(|()| std::fs::write(own_file(home, &id), picture))
            .map_err(|e| format!("{}: {e}", folder.display()))
    }

    /// A game's picture has changed.
    pub fn forget_picture(&mut self, path: &Path) {
        self.pictures.remove(path);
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
                    ui.label(RichText::new("Library").font(theme::title(34.0)));
                    ui.add_space(8.0);
                    if self.looking.is_some() {
                        ui.add(egui::Spinner::new().color(SUN));
                    } else if ui.button("Add a folder…").clicked() {
                        self.picking = Some(job::pick_folder(&ctx, frame, "Folder with disc images"));
                    }
                    if !s.folders.is_empty() && self.looking.is_none() && ui.button("Look again").clicked() {
                        self.look(&ctx, home, s);
                    }
                });
                ui.add_space(10.0);
                self.grid(ui, home, on, &mut acts);
                if self.entries.is_empty() && self.looking.is_none() {
                    ui.add_space(18.0);
                    ui.label(RichText::new("No disc images yet").font(theme::title(24.0)));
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
        let count = self.entries.len() + 1;
        let rows = count.div_ceil(columns as usize);
        let (all, _) = ui.allocate_exact_size(vec2(width, rows as f32 * (size.y + GAP) - GAP), Sense::hover());
        for i in 0..count {
            let (x, y) = (i % columns as usize, i / columns as usize);
            let at = Rect::from_min_size(all.min + vec2(x as f32 * (size.x + GAP), y as f32 * (size.y + GAP)), size);
            if !ui.is_rect_visible(at) {
                continue;
            }
            let Some(e) = i.checked_sub(1).map(|i| &self.entries[i]) else {
                console_tile(ui, at, on, acts);
                continue;
            };
            let picture = self.pictures.entry(e.path.clone()).or_insert_with(|| {
                let own = || e.picture.clone().or_else(|| std::fs::read(own_file(home, &key(e))).ok());
                std::fs::read(cover_file(home, e)).ok().or_else(own).and_then(|png| texture(&ctx, &png))
            });
            if let Some(asked) = game_tile(ui, at, e, picture.as_ref(), on, acts) {
                self.asked = Some(asked);
            }
        }
    }

    fn explain(&mut self, ctx: &egui::Context) {
        let Some(e) = &self.asked else { return };
        let Kind::Unplayable(why) = &e.kind else { return };
        let mut close = false;
        let shown = egui::Modal::new(egui::Id::unique("why not")).show(ctx, |ui| {
            ui.set_width(460.0_f32.min(ui.ctx().content_rect().width() - 60.0));
            ui.label(RichText::new(format!("{} cannot start", e.title)).font(theme::title(26.0)));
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
    p.rect_filled(at, 10.0, if lit { RAISED } else { PANEL });
    if lit && playable {
        p.rect_stroke(at, 10.0, Stroke::new(1.5, SUN.gamma_multiply(0.7)), StrokeKind::Inside);
    }
    Rect::from_min_max(at.min, pos2(at.right(), at.bottom() - 58.0)).shrink(6.0)
}

fn caption(ui: &Ui, art: Rect, title: &str, below: &str, color: Color32) {
    let (x, width) = (art.left() + 6.0, art.width() - 12.0);
    theme::paint_text(ui.painter(), pos2(x, art.bottom() + 9.0), Align2::LEFT_TOP, title, theme::bold(16.0), INK, width);
    theme::paint_text(ui.painter(), pos2(x, art.bottom() + 31.0), Align2::LEFT_TOP, below, egui::FontId::proportional(13.5), color, width);
}

/// A double click anywhere, a click on the mark in the middle, or a click that
/// is not the mouse's: Enter, or a screen reader.
fn starts(ui: &Ui, r: &egui::Response, art: Rect) -> bool {
    let on_mark = || ui.input(|i| i.pointer.interact_pos()).is_some_and(|p| p.distance(art.center()) < 28.0);
    r.double_clicked() || r.clicked() && (!r.clicked_by(egui::PointerButton::Primary) || on_mark())
}

fn play_mark(ui: &Ui, art: Rect) {
    ui.painter().circle_filled(art.center(), 25.0, SUN);
    theme::icon(ui.painter(), Rect::from_center_size(art.center() + vec2(1.0, 0.0), vec2(26.0, 26.0)), Icon::Play, NIGHT);
}

fn console_tile(ui: &mut Ui, at: Rect, on: bool, acts: &mut Vec<Act>) {
    let r = ui.interact(at, ui.scope_id().with("console"), Sense::click());
    r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Console, without a disc"));
    let art = frame_of(ui, at, &r, true);
    let p = ui.painter().with_clip_rect(art);
    p.rect_filled(art, 6.0, NIGHT);
    theme::sky(&p, Rect::from_min_max(art.min, pos2(art.right(), art.top() + art.height() * 0.72)), 1.0);
    theme::sun(&p, art.center().x, art.top() + art.height() * 0.72, art.height() * 0.2, 0.5);
    theme::horizon(&p, Rect::from_min_size(pos2(art.left(), art.top() + art.height() * 0.72), vec2(art.width(), 2.0)), 1.0);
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
    p.rect_filled(art, 6.0, NIGHT);
    match picture {
        Some(t) => {
            let size = t.size_vec2();
            let small = size.x < 200.0;
            if small {
                backdrop(&p, art, &e.title, bad);
            }
            let k = if small { (art.height() * 0.62 / size.y).min(1.6) } else { (art.width() / size.x).max(art.height() / size.y) };
            let tint = Color32::WHITE.gamma_multiply(if bad { 0.35 } else { 1.0 });
            p.image(t.id(), Rect::from_center_size(art.center(), size * k), Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), tint);
        }
        None => {
            backdrop(&p, art, &e.title, bad);
            // A disc coming up over the horizon.
            let c = pos2(art.center().x, art.bottom() - 2.0);
            let pen = |a: f32| Stroke::new(1.5, INK.gamma_multiply(if bad { a * 0.4 } else { a }));
            for (r, a) in [(0.14, 0.9), (0.20, 0.5), (0.52, 0.25), (0.60, 0.7)] {
                p.circle_stroke(c, art.height() * r, pen(a));
            }
        }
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
        p.circle_filled(spot.center(), 16.0, NIGHT.gamma_multiply(0.8));
        theme::icon(&p, spot.shrink(2.0), Icon::Warning, BAD);
    } else if r.hovered() || r.has_focus() {
        play_mark(ui, art);
    }
    let mut asked = None;
    r.context_menu(|ui| {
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
            reveal(&e.path);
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

/// A sky of the game's own, for want of a picture.
fn backdrop(p: &egui::Painter, art: Rect, title: &str, bad: bool) {
    const N: usize = 12;
    let hash = title.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
    let hue = [0.60, 0.68, 0.53, 0.92, 0.80, 0.98][hash as usize % 6];
    let strength = if bad { 0.35 } else { 1.0 };
    let sky = egui::Rgba::from(Color32::from(egui::ecolor::Hsva::new(hue, 0.55, 0.42, 1.0)));
    let (night, ember) = (egui::Rgba::from(NIGHT), egui::Rgba::from(EMBER));
    let mut mesh = egui::Mesh::default();
    for i in 0..(N + 1) * (N + 1) {
        let (x, y) = ((i % (N + 1)) as f32 / N as f32, (i / (N + 1)) as f32 / N as f32);
        let glow = y.powi(4) * (-((x - 0.5) * 2.4).powi(2)).exp() * 0.75;
        let c = night * (1.0 - y * strength) + sky * (y * strength) + ember * (glow * strength);
        mesh.colored_vertex(art.min + art.size() * vec2(x, y), Color32::from(c));
    }
    for y in 0..N as u32 {
        for x in 0..N as u32 {
            let (a, row) = (y * (N as u32 + 1) + x, N as u32 + 1);
            mesh.add_triangle(a, a + 1, a + row);
            mesh.add_triangle(a + 1, a + row, a + row + 1);
        }
    }
    p.add(mesh);
}

/// Open the folder a file is in, with the file marked where that is possible.
pub fn open_folder(path: &Path) {
    let program = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    let _ = std::process::Command::new(program).arg(path).spawn();
}

pub fn reveal(path: &Path) {
    #[cfg(windows)]
    let _ = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn()
    };
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(path.parent().unwrap_or(path)).spawn();
}
