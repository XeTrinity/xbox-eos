//! The page with the user's hard drives: making them, attaching one to the
//! console, and what is on them.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use eframe::egui::{self, Color32, Rect, RichText, Sense, Ui, vec2};
use xe_machine::content::{self, Content, Kind};
use xe_machine::disk_image::DiskImage;
use xe_machine::fatx::{self, Item, STORAGE, Volume};
use xe_machine::package::Package;

use crate::app::Act;
use crate::job::{self, Job, Picked};
use crate::settings::Settings;
use crate::theme::{self, BAD, EMBER, GOOD, INK, Icon, LINE, MUTED, SUN, muted, small};

/// Sizes the console was sold with, in GB.
const SIZES: [u64; 6] = [20, 60, 120, 250, 320, 500];
pub const USUAL: u64 = 120;

struct Node {
    item: Item,
    bytes: u64,
    inside: Vec<Node>,
}

struct Inside {
    bytes: u64,
    free: u64,
    contents: Vec<Content>,
    files: Vec<Node>,
}

enum State {
    Ready(Inside),
    /// Made before xbox-eos formatted drives itself.
    Blank(u64),
    /// Open in another window, or in a console that has not let go yet.
    InUse,
    Bad(String),
}

struct Drive {
    path: PathBuf,
    state: State,
}

struct Making {
    name: String,
    gb: u64,
    trouble: Option<String>,
}

#[derive(Default)]
struct Progress {
    done: AtomicU64,
    all: AtomicU64,
}

struct Work {
    title: String,
    progress: Arc<Progress>,
    job: Option<Job<Result<String, String>>>,
}

/// Something to copy out of a drive: paths from its root.
#[derive(Clone)]
struct Out {
    drive: PathBuf,
    name: String,
    items: Vec<Item>,
    bytes: u64,
}

#[derive(Default)]
pub struct Drives {
    list: Vec<Drive>,
    looking: Option<Job<Vec<Drive>>>,
    /// Look again once the present look is over.
    stale: bool,
    chosen: Option<PathBuf>,
    all_files: bool,
    making: Option<Making>,
    work: Option<Work>,
    installing: Option<(PathBuf, Picked)>,
    copying: Option<(Out, Picked)>,
    adding: Option<Picked>,
}

fn tree(v: &mut Volume, items: Vec<Item>) -> std::io::Result<Vec<Node>> {
    let mut out = Vec::new();
    for item in items {
        let list = v.list(&item)?;
        let inside = tree(v, list)?;
        let bytes = item.size as u64 + inside.iter().map(|n| n.bytes).sum::<u64>();
        out.push(Node { item, bytes, inside });
    }
    Ok(out)
}

fn look_into(path: &Path) -> State {
    let look = || {
        let mut disk = DiskImage::open(path, true)?;
        if !fatx::formatted(&mut disk) {
            return Ok(State::Blank(disk.sectors * 512));
        }
        let mut v = Volume::open(&mut disk, STORAGE)?;
        let root = v.root()?;
        Ok(State::Ready(Inside { bytes: v.bytes(), free: v.free_bytes(), contents: content::contents(&mut v)?, files: tree(&mut v, root)? }))
    };
    look().unwrap_or_else(|e: std::io::Error| match e.kind() {
        std::io::ErrorKind::WouldBlock => State::InUse,
        std::io::ErrorKind::NotFound => State::Bad("The file is not there any more.".into()),
        _ => State::Bad(format!("It cannot be used: {e}.")),
    })
}

pub fn name(path: &Path) -> String {
    path.file_stem().unwrap_or_default().to_string_lossy().into_owned()
}

/// Make a formatted drive in the user's folder.
pub fn make(home: &Path, name: &str, gb: u64) -> Result<PathBuf, String> {
    let name = name.trim();
    if name.is_empty() || name.starts_with('.') || name.contains(|c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c)) {
        return Err(r#"A name cannot be empty, start with a dot or have any of \ / : * ? " < > |"#.into());
    }
    let folder = home.join("drives");
    let path = folder.join(format!("{name}.img"));
    std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    DiskImage::create(&path, gb * 1_000_000_000 / 512).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => format!("There is a drive called {name} already."),
        _ => format!("{}: {e}", path.display()),
    })?;
    DiskImage::open(&path, false).and_then(|mut d| fatx::format(&mut d)).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

/// Every drive there is to know about.
fn known(home: &Path, s: &Settings, attached: Option<&Path>) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = [home.to_path_buf(), home.join("drives")]
        .iter()
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|d| d.flatten().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("img")))
        .collect();
    all.extend(s.drives.iter().map(|d| home.join(d)).chain(attached.map(Path::to_path_buf)));
    all.sort();
    all.dedup();
    all
}

/// A name from the drive as one for the computer.
fn plain(name: &str) -> String {
    let n = name.replace(|c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c), "_");
    if n.trim_matches(['.', ' ']).is_empty() { "_".repeat(n.len()) } else { n }
}

/// Copy an item of the volume, with all it holds, into a folder.
fn copy_out(v: &mut Volume, item: &Item, to: &Path, p: &Progress) -> std::io::Result<()> {
    let to = to.join(plain(&item.name));
    if item.directory {
        std::fs::create_dir_all(&to)?;
        return v.list(item)?.iter().try_for_each(|i| copy_out(v, i, &to, p));
    }
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&to)?;
    let copied = v.copy(item, u32::MAX, &mut file, |n| {
        p.done.fetch_add(n as u64, Relaxed);
    });
    if copied.is_err() {
        drop(file);
        let _ = std::fs::remove_file(&to);
    }
    copied
}

fn install(drive: &Path, files: &[PathBuf], p: &Progress) -> Result<String, String> {
    let mut done = Vec::new();
    let mut unlicensed = false;
    for f in files {
        let run = || {
            let package = Package::open(f)?;
            let what = (package.name.clone(), package.licensed());
            let mut disk = DiskImage::open(drive, false)?;
            package.install(&mut disk, |n, all| {
                p.done.store(n as u64, Relaxed);
                p.all.store(all as u64, Relaxed);
            })?;
            Ok(what)
        };
        let (name, licensed) = run().map_err(|e: std::io::Error| {
            let before = if done.is_empty() { String::new() } else { format!(" Installed before that: {}.", done.join(", ")) };
            format!("{} was not installed: {e}.{before}", f.file_name().unwrap_or_default().to_string_lossy())
        })?;
        unlicensed |= !licensed;
        done.push(name);
    }
    let note = if unlicensed { " It names no console or profile that may play it, so the console will list it but not start it." } else { "" };
    Ok(format!("Installed: {}.{note}", done.join(", ")))
}

impl Drives {
    pub fn look(&mut self, ctx: &egui::Context, home: &Path, s: &Settings, attached: Option<&Path>) {
        if self.looking.is_some() {
            self.stale = true;
            return;
        }
        let paths = known(home, s, attached);
        self.looking = Some(Job::new(ctx, move || paths.into_iter().map(|path| Drive { state: look_into(&path), path }).collect()));
    }

    pub fn busy(&self) -> bool {
        self.work.is_some()
    }

    /// Files dropped on the page.
    pub fn take(&mut self, ctx: &egui::Context, home: &Path, s: &mut Settings, files: Vec<PathBuf>) -> bool {
        let (images, packages): (Vec<_>, Vec<_>) = files.into_iter().partition(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("img")));
        let new = !images.is_empty();
        self.chosen = images.last().cloned().or(self.chosen.take());
        self.remember(home, s, images);
        if let Some(drive) = self.chosen.clone().filter(|_| !packages.is_empty()) {
            self.install(ctx, drive, packages);
        }
        new
    }

    fn remember(&self, home: &Path, s: &mut Settings, images: Vec<PathBuf>) {
        s.drives.extend(images.into_iter().map(|p| p.strip_prefix(home).map(Path::to_path_buf).unwrap_or(p)));
        s.drives.sort();
        s.drives.dedup();
    }

    fn start(&mut self, ctx: &egui::Context, title: String, all: u64, work: impl FnOnce(&Progress) -> Result<String, String> + Send + 'static) {
        let progress = Arc::new(Progress { done: 0.into(), all: all.into() });
        let p = progress.clone();
        self.work = Some(Work { title, progress, job: Some(Job::new(ctx, move || work(&p))) });
    }

    fn install(&mut self, ctx: &egui::Context, drive: PathBuf, files: Vec<PathBuf>) {
        if self.work.is_none() {
            self.start(ctx, format!("Installing on {}", name(&drive)), 0, move |p| install(&drive, &files, p));
        }
    }

    /// `on` is whether a console holds the attached drive, which nothing else
    /// may touch then.
    pub fn show(&mut self, ui: &mut Ui, frame: &eframe::Frame, home: &Path, s: &mut Settings, attached: Option<&Path>, on: bool) -> Vec<Act> {
        let mut acts = Vec::new();
        let ctx = ui.ctx().clone();
        if let Some(new) = job::take(&mut self.looking) {
            let mut old = std::mem::replace(&mut self.list, new);
            // What was on a drive before the console took it is better than
            // nothing.
            for d in self.list.iter_mut().filter(|d| matches!(d.state, State::InUse)) {
                if let Some(o) = old.iter_mut().find(|o| o.path == d.path && matches!(o.state, State::Ready(_))) {
                    std::mem::swap(&mut o.state, &mut d.state);
                }
            }
            if self.chosen.as_ref().is_none_or(|c| self.list.iter().all(|d| d.path != *c)) {
                self.chosen = attached.map(Path::to_path_buf).or_else(|| self.list.first().map(|d| d.path.clone()));
            }
            self.list.sort_by_key(|d| attached != Some(&d.path));
            if std::mem::take(&mut self.stale) {
                self.look(&ctx, home, s, attached);
            }
        }
        if let Some(w) = &mut self.work
            && let Some(done) = w.job.as_ref().and_then(Job::poll)
        {
            self.work = None;
            acts.push(match done.unwrap_or_else(|| Err("Something went wrong inside xbox-eos.".into())) {
                Ok(what) => Act::Say(what, false),
                Err(why) => Act::Say(why, true),
            });
            self.look(&ctx, home, s, attached);
        }
        if let Some((drive, job)) = &self.installing
            && let Some(files) = job.poll()
        {
            let drive = drive.clone();
            self.installing = None;
            if let Some(files) = files.filter(|f| !f.is_empty()) {
                self.install(&ctx, drive, files);
            }
        }
        if let Some((out, job)) = &self.copying
            && let Some(to) = job.poll()
        {
            let out = out.clone();
            self.copying = None;
            if let Some(to) = to.and_then(|t| t.into_iter().next()) {
                self.copy(&ctx, out, to);
            }
        }
        if let Some(images) = job::take(&mut self.adding).filter(|i| !i.is_empty()) {
            self.take(&ctx, home, s, images);
            acts.push(Act::Keep);
            self.look(&ctx, home, s, attached);
        }

        egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            egui::Frame::new().inner_margin(egui::Margin { left: 28, right: 28, top: 22, bottom: 28 }).show(ui, |ui| {
                ui.set_max_width(ui.available_width().min(900.0));
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Hard drives").font(theme::title(34.0)));
                    ui.add_space(8.0);
                    if ui.button("New drive…").clicked() && self.making.is_none() {
                        self.making = Some(Making { name: self.fresh_name(), gb: USUAL, trouble: None });
                    }
                    if ui.button("Add a file…").on_hover_text("A hard drive made by xbox-eos that is somewhere else").clicked() {
                        self.adding = Some(job::pick_files(&ctx, frame, "Hard drive", &[("Hard drives of xbox-eos", &["img"])]));
                    }
                    if self.looking.is_some() {
                        ui.add(egui::Spinner::new().color(SUN));
                    }
                });
                ui.label(muted("Profiles, saved games and installed games live on the console's hard drive. It has one at a time."));
                ui.add_space(10.0);
                self.new_drive(ui, home, s, attached, on, &mut acts);
                self.working(ui);
                let list = std::mem::take(&mut self.list);
                for d in &list {
                    self.drive(ui, frame, d, attached, on, &mut acts);
                    ui.add_space(8.0);
                }
                self.list = list;
                if self.list.is_empty() && self.looking.is_none() && self.making.is_none() {
                    ui.label(muted("There is none yet. Without one the console starts, but keeps nothing."));
                }
            });
        });
        acts
    }

    fn fresh_name(&self) -> String {
        let taken = |n: &str| self.list.iter().any(|d| name(&d.path).eq_ignore_ascii_case(n));
        (1..).map(|n| if n == 1 { "Hard drive".to_string() } else { format!("Hard drive {n}") }).find(|n| !taken(n)).unwrap()
    }

    fn new_drive(&mut self, ui: &mut Ui, home: &Path, s: &mut Settings, attached: Option<&Path>, on: bool, acts: &mut Vec<Act>) {
        let Some(m) = &mut self.making else { return };
        let (mut go, mut close) = (false, false);
        theme::sheet(ui, |ui| {
            ui.label(RichText::new("New hard drive").font(theme::title(22.0)));
            ui.horizontal(|ui| {
                let l = ui.label("Name");
                let r = ui.add(egui::TextEdit::singleline(&mut m.name).desired_width(260.0).margin(egui::Margin::symmetric(10, 7))).labelled_by(l.id);
                go = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Size");
                for gb in SIZES {
                    ui.selectable_value(&mut m.gb, gb, format!("{gb} GB"));
                }
                ui.add(egui::DragValue::new(&mut m.gb).range(8..=2000).suffix(" GB")).on_hover_text("Any size from 8 to 2000 GB: drag, or click and type");
            });
            ui.label(small("The console keeps 5 GB for itself. The file starts small and grows with what is stored on the drive."));
            if let Some(t) = &m.trouble {
                ui.label(RichText::new(t).color(BAD));
            }
            ui.horizontal(|ui| {
                go |= ui.add(theme::primary("Make it")).clicked();
                close = ui.button("Cancel").clicked();
            });
        });
        ui.add_space(8.0);
        if close {
            self.making = None;
        } else if go {
            match make(home, &m.name, m.gb) {
                Ok(path) => {
                    self.making = None;
                    self.chosen = Some(path.clone());
                    if attached.is_none() && !on {
                        acts.push(Act::Attach(Some(path)));
                    }
                    self.look(&ui.ctx().clone(), home, s, attached);
                }
                Err(e) => m.trouble = Some(e),
            }
        }
    }

    fn working(&self, ui: &mut Ui) {
        let Some(w) = &self.work else { return };
        theme::sheet(ui, |ui| {
            let (done, all) = (w.progress.done.load(Relaxed), w.progress.all.load(Relaxed));
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().color(SUN));
                theme::clipped(ui, w.title.as_str());
            });
            if all > 0 {
                ui.add(egui::ProgressBar::new(done as f32 / all as f32).fill(SUN).desired_height(6.0));
            }
        });
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        ui.add_space(8.0);
    }

    fn drive(&mut self, ui: &mut Ui, frame: &eframe::Frame, d: &Drive, attached: Option<&Path>, on: bool, acts: &mut Vec<Act>) {
        let ctx = ui.ctx().clone();
        let mine = attached == Some(&d.path);
        // Nothing may write to it, or read what is about to change.
        let held = matches!(d.state, State::InUse) || mine && on;
        let free = !held && self.work.is_none();
        let open = self.chosen.as_ref() == Some(&d.path);
        theme::sheet(ui, |ui| {
            ui.horizontal(|ui| {
                theme::glyph(ui, Icon::Drive, 28.0, if mine { SUN } else { MUTED });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let usable = !matches!(d.state, State::Bad(_));
                    let why = "Turn the console off first.";
                    if mine {
                        if ui.add_enabled(!on, egui::Button::new("Detach")).on_disabled_hover_text(why).clicked() {
                            acts.push(Act::Attach(None));
                        }
                    } else if usable && ui.add_enabled(!on, egui::Button::new("Attach")).on_disabled_hover_text(why).clicked() {
                        acts.push(Act::Attach(Some(d.path.clone())));
                    }
                    let shown = ui.link(if open { "Close" } else { "Look inside" }).clicked();
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let title = egui::Label::new(RichText::new(name(&d.path)).font(theme::bold(18.0))).truncate().sense(Sense::click());
                        let room = (ui.available_width() - if mine { 110.0 } else { 0.0 }).max(40.0);
                        let title = ui.scope(|ui| {
                            ui.set_max_width(room);
                            ui.add(title)
                        });
                        if title.inner.on_hover_text(d.path.display().to_string()).clicked() || shown {
                            self.chosen = if open { Some(PathBuf::new()) } else { Some(d.path.clone()) };
                        }
                        if mine {
                            ui.label(RichText::new("in the console").size(14.0).color(SUN));
                        }
                    });
                });
            });
            match &d.state {
                State::Ready(i) => self.inside(ui, frame, d, i, open, held, free, acts),
                State::Blank(bytes) => {
                    ui.label(muted(format!("{}, not formatted yet.", theme::bytes(*bytes))));
                    if ui.add_enabled(free, egui::Button::new("Format it")).clicked() {
                        let path = d.path.clone();
                        self.start(&ctx, format!("Formatting {}", name(&path)), 0, move |_| {
                            let done = DiskImage::open(&path, false).and_then(|mut disk| if fatx::formatted(&mut disk) { Ok(()) } else { fatx::format(&mut disk) });
                            done.map(|()| "The drive is ready.".into()).map_err(|e| format!("It could not be formatted: {e}."))
                        });
                    }
                }
                State::InUse => {
                    ui.label(muted("A console is using it. What is on it can be seen when that is off."));
                }
                State::Bad(why) => {
                    ui.label(RichText::new(why).color(BAD));
                    if !mine && ui.button("Take it off the list").clicked() {
                        acts.push(Act::Forget(d.path.clone()));
                    }
                }
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn inside(&mut self, ui: &mut Ui, frame: &eframe::Frame, d: &Drive, i: &Inside, open: bool, held: bool, free: bool, acts: &mut Vec<Act>) {
        let ctx = ui.ctx().clone();
        let shares = shares(i);
        room(ui, i, &shares);
        if !open {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for (name, bytes, color) in &shares {
                let (dot, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                ui.painter().circle_filled(dot.center(), 4.0, *color);
                ui.label(small(format!("{name} {}", theme::bytes(*bytes))));
                ui.add_space(8.0);
            }
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.all_files, false, "Contents");
            ui.selectable_value(&mut self.all_files, true, "All files");
            ui.add_space(12.0);
            if ui.add_enabled(free, egui::Button::new("Install a package…")).on_hover_text("A game, demo or add-on from a console's drive, or an .xcp").clicked() {
                self.installing = Some((d.path.clone(), job::pick_files(&ctx, frame, "Packages to install", &[])));
            }
            if ui.button("Show the file").clicked() {
                acts.push(Act::Reveal(d.path.clone()));
            }
        });
        if held {
            ui.label(small("The console is using this drive, so this is how it was before. Turn the console off to change it or copy from it."));
        }
        ui.add_space(4.0);
        let mut out = None;
        if self.all_files {
            nodes(ui, &i.files, &mut Vec::new(), &i.contents, free, &mut out);
        } else if i.contents.is_empty() {
            ui.label(muted("Nothing yet. The console puts profiles and saves here, and packages can be installed."));
        } else {
            for c in &i.contents {
                row(ui, &title(c), &about(c), c.bytes, free, || out = Some((c.name.clone(), c.path.clone(), c.bytes)));
            }
        }
        if let Some((name, items, bytes)) = out {
            let out = Out { drive: d.path.clone(), name, items, bytes };
            self.copying = Some((out, job::pick_folder(&ctx, frame, "Copy it to")));
        }
    }

    fn copy(&mut self, ctx: &egui::Context, out: Out, to: PathBuf) {
        if self.work.is_some() {
            return;
        }
        self.start(ctx, format!("Copying {}", out.name), out.bytes, move |p| {
            let run = || {
                let mut disk = DiskImage::open(&out.drive, true)?;
                let mut v = Volume::open(&mut disk, STORAGE)?;
                let last = out.items.last().unwrap();
                copy_out(&mut v, last, &to, p)?;
                // A large package keeps the rest of its data next to it.
                if !last.directory
                    && let Some(folder) = out.items.len().checked_sub(2)
                {
                    let beside = format!("{}.data", last.name);
                    if let Some(data) = v.list(&out.items[folder])?.into_iter().find(|i| i.directory && i.name == beside) {
                        copy_out(&mut v, &data, &to, p)?;
                    }
                }
                Ok(())
            };
            run().map(|()| format!("{} is in {}.", out.name, to.display())).map_err(|e: std::io::Error| match e.kind() {
                std::io::ErrorKind::AlreadyExists => format!("{} has a file of that name already.", to.display()),
                _ => format!("{} was not copied: {e}.", out.name),
            })
        });
    }
}

fn shares(i: &Inside) -> Vec<(&'static str, u64, Color32)> {
    let sum = |kinds: &[Kind]| i.contents.iter().filter(|c| kinds.contains(&c.kind)).map(|c| c.bytes).sum::<u64>();
    let games = sum(&[Kind::Game]);
    let more = sum(&[Kind::AddOn, Kind::Update]);
    let saves = sum(&[Kind::Save, Kind::Profile]);
    // Files fill whole clusters, and folders take some as well.
    let other = (i.bytes - i.free).saturating_sub(games + more + saves);
    let all = [("Games", games, SUN), ("Add-ons and updates", more, EMBER), ("Profiles and saves", saves, GOOD), ("Everything else", other, MUTED)];
    all.into_iter().filter(|s| s.1 > 0).collect()
}

/// How full the drive is, and of what.
fn room(ui: &mut Ui, i: &Inside, shares: &[(&str, u64, Color32)]) {
    let (bar, _) = ui.allocate_exact_size(vec2(ui.available_width(), 8.0), Sense::hover());
    ui.painter().rect_filled(bar, 4.0, LINE);
    let mut x = bar.left();
    for (_, bytes, color) in shares {
        let w = (bar.width() * (*bytes as f64 / i.bytes.max(1) as f64) as f32).max(2.0);
        let part = Rect::from_min_size(egui::pos2(x, bar.top()), vec2(w, bar.height())).intersect(bar);
        ui.painter().rect_filled(part, 0.0, *color);
        x += w;
    }
    ui.label(small(format!("{} free of {}", theme::bytes(i.free), theme::bytes(i.bytes))));
}

fn title(c: &Content) -> String {
    [&c.name, &c.game].into_iter().find(|n| !n.is_empty()).cloned().unwrap_or_else(|| format!("{:08X}", c.title))
}

fn about(c: &Content) -> String {
    let kind = match c.kind {
        Kind::Game => "Game",
        Kind::AddOn => "Add-on",
        Kind::Update => "Update",
        Kind::Save => "Saved game",
        Kind::Profile => "Profile",
        Kind::Other => "Other",
    };
    if c.game.is_empty() || c.game == c.name || c.kind == Kind::Profile { kind.into() } else { format!("{kind}, {}", c.game) }
}

fn row(ui: &mut Ui, name: &str, about: &str, bytes: u64, free: bool, copy: impl FnOnce()) {
    ui.horizontal(|ui| {
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add_enabled(free, egui::Link::new(RichText::new("Copy out…").size(14.0))).clicked() {
                copy();
            }
            ui.add_sized(vec2(76.0, 20.0), egui::Label::new(small(theme::bytes(bytes))));
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let room = ui.available_width();
                ui.scope(|ui| {
                    ui.set_max_width(if about.is_empty() { room } else { room * 0.6 });
                    theme::clipped(ui, RichText::new(name).color(INK));
                });
                if !about.is_empty() {
                    theme::clipped(ui, small(about));
                }
            });
        });
    });
}

fn nodes(ui: &mut Ui, list: &[Node], above: &mut Vec<Item>, contents: &[Content], free: bool, out: &mut Option<(String, Vec<Item>, u64)>) {
    for n in list {
        above.push(n.item.clone());
        let mut copy = || *out = Some((n.item.name.clone(), above.clone(), n.bytes));
        if n.item.directory {
            // The console's own names are numbers; say which game's.
            let game = u32::from_str_radix(&n.item.name, 16).ok().filter(|_| n.item.name.len() == 8);
            let game = game.and_then(|g| contents.iter().find(|c| c.title == g && !c.game.is_empty()));
            let label = game.map_or(n.item.name.clone(), |c| format!("{}  ({})", n.item.name, c.game));
            let id = ui.make_persistent_id(above.iter().map(|i| i.name.as_str()).collect::<Vec<_>>());
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, above.len() < 2)
                .show_header(ui, |ui| row(ui, &label, "", n.bytes, free, &mut copy))
                .body(|ui| nodes(ui, &n.inside, above, contents, free, out));
        } else {
            row(ui, &n.item.name, "", n.bytes, free, copy);
        }
        above.pop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_drive_is_formatted_listed_and_gives_its_files_back() {
        let home = std::env::temp_dir().join(format!("xe-view-drives-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert!(make(&home, "a/b", 20).is_err());
        let path = make(&home, "Mine", 20).unwrap();
        assert!(make(&home, "Mine", 20).is_err(), "never replaces one");
        assert_eq!(known(&home, &Settings::default(), Some(&path)), [path.clone()]);

        {
            let mut disk = DiskImage::open(&path, false).unwrap();
            assert!(matches!(look_into(&path), State::InUse));
            let mut v = Volume::open(&mut disk, STORAGE).unwrap();
            let dir = v.make_directory(&["Content", "Deep"], &fatx::SOME_DAY).unwrap();
            v.add_file(dir, "note", b"hello", &fatx::SOME_DAY).unwrap();
            v.commit().unwrap();
        }
        let State::Ready(i) = look_into(&path) else { panic!("not ready") };
        assert_eq!(i.files.iter().map(|n| n.item.name.as_str()).collect::<Vec<_>>(), ["name.txt", "Content"]);
        assert_eq!(i.files[1].bytes, 5);

        let mut disk = DiskImage::open(&path, true).unwrap();
        let mut v = Volume::open(&mut disk, STORAGE).unwrap();
        let p = Progress::default();
        copy_out(&mut v, &i.files[1].item, &home, &p).unwrap();
        assert_eq!(std::fs::read(home.join("Content/Deep/note")).unwrap(), b"hello");
        assert_eq!(p.done.load(Relaxed), 5);
        assert!(copy_out(&mut v, &i.files[1].item, &home, &p).is_err(), "never replaces a file");
        assert_eq!([plain(".."), plain("a:b"), plain("save.dat")], ["__", "a_b", "save.dat"]);
        std::fs::remove_dir_all(&home).unwrap();
    }
}
