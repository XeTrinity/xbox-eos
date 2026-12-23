//! The app: its pages, what the user can do, and the console at its foot.

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, Key, Rect, RichText, Sense, Ui, pos2, vec2};
use xe_boot::BootConfig;
use xe_gpu::host::Card;
use xe_machine::Stage;

use crate::bar;
use crate::console::{Console, Launch};
use crate::drives::{self, Drives};
use crate::input::{self, CONTROLS, Controls, Input};
use crate::job::{self, Picked};
use crate::options;
use crate::library::Library;
use xe_boot::settings::Settings;
use xe_boot::shelf;
use crate::setup::Setup;
use crate::sound::Sound;
use crate::theme::{self, BAD, GROUND, INK, LINE, MUTED, muted, small};
use crate::worker::{Cmd, RunState};
use crate::{Options, machine};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Library,
    Drives,
    Setup,
    Settings,
    /// The console's picture.
    Watch,
}

/// What the user asked for.
pub enum Act {
    Go(Page),
    Watch,
    /// Start the console, or start it anew, with this disc.
    Start(Option<PathBuf>),
    /// Start it with what is in the drive.
    StartTray,
    AskStop,
    AskRestart,
    TogglePause,
    PickDisc,
    Insert(PathBuf),
    TakeOut,
    Eject,
    Save,
    Load,
    Cover,
    /// Put this hard drive into the console, or none.
    Attach(Option<PathBuf>),
    /// Take a hard drive off the list.
    Forget(PathBuf),
    /// Show a file in the system's file manager.
    Reveal(PathBuf),
    /// Open a folder in it.
    Open(PathBuf),
    /// Go through the library's folders again.
    LookAgain,
    Say(String, bool),
    Fullscreen,
    /// Show more or less about the frames.
    Stats,
    Developer,
    /// The settings changed; keep them.
    Keep,
}

#[derive(Clone, Copy, PartialEq)]
enum Question {
    Stop,
    Restart,
    Close,
}

struct Toast {
    text: String,
    bad: bool,
    since: Instant,
}

pub struct App {
    home: PathBuf,
    settings: Settings,
    options: Options,
    card: Option<Card>,
    page: Page,
    console: Console,
    sound: Sound,
    input: Input,
    controls: Controls,
    /// What is held, whether or not the console is told.
    held_now: Controls,
    options_page: options::Page,
    setup: Setup,
    library: Library,
    drives: Drives,
    /// Whether a console had the drives a moment ago.
    held: bool,
    /// The disc in the drive while the console is off.
    tray: Option<PathBuf>,
    picking_disc: Option<Picked>,
    question: Option<Question>,
    toast: Option<Toast>,
    /// The last message of the emulator that was shown.
    told: String,
    developer: bool,
    machine_inside: bool,
    /// Whether the console's bar stays over the picture.
    menu: bool,
    fullscreen: bool,
    moved: Instant,
    t0: Instant,
    snapped: bool,
    closing: bool,
    naming: Option<(u32, Receiver<(String, Vec<u8>)>)>,
    asked_name: Instant,
    /// What the window is called.
    called: Option<String>,
}

impl App {
    pub fn new(cc: &eframe::CreationContext, options: Options, card: Option<Card>) -> Self {
        let ctx = &cc.egui_ctx;
        theme::install(ctx);
        let home = options.home.clone();
        let (settings, trouble) = Settings::load(&home);
        theme::set_accent(ctx, settings.accent);
        let mut sound = Sound::new(settings.mute || options.mute);
        sound.volume = settings.volume;
        let setup = Setup::new(&home);
        let mut app = App {
            page: Page::Library,
            card,
            console: Console::default(),
            sound,
            input: Input::new(),
            controls: Controls::default(),
            held_now: Controls::default(),
            options_page: options::Page::default(),
            setup,
            library: Library::new(&home),
            drives: Drives::default(),
            held: false,
            tray: options.disc.clone(),
            picking_disc: None,
            question: None,
            toast: None,
            told: String::new(),
            developer: options.developer,
            machine_inside: false,
            menu: false,
            fullscreen: false,
            moved: Instant::now(),
            t0: Instant::now(),
            snapped: false,
            closing: false,
            naming: None,
            asked_name: Instant::now(),
            called: None,
            home,
            settings,
            options,
        };
        if let Some(t) = trouble {
            app.say(t, true);
        }
        if app.options.alone {
            app.start(app.options.resume.clone());
            app.set_fullscreen(ctx, app.settings.fullscreen);
            return app;
        }
        app.setup.take(ctx, app.options.look.clone());
        app.library.look(ctx, &app.home, &app.settings);
        if !app.ready() {
            app.page = Page::Setup;
            // Whatever the user has put there by hand.
            app.setup.take(ctx, vec![app.home.clone()].into_iter().filter(|h| h.is_dir()).collect());
        }
        if app.options.start && !app.ready() {
            app.say("Set up your console first.", false);
        } else if app.options.start {
            app.start(app.options.resume.clone());
        }
        if let Some(page) = app.options.page {
            app.page = page;
            app.look_at_drives(ctx);
        }
        app
    }

    /// Where the files of the console are, unless the command line names
    /// others.
    fn boot(&self) -> BootConfig {
        let mut b = BootConfig::in_folder(&self.home);
        let o = &self.options;
        for (to, from) in [(&mut b.nand, &o.nand), (&mut b.keys, &o.keys), (&mut b.fuses, &o.fuses)] {
            if let Some(f) = from {
                *to = f.clone();
            }
        }
        b.strict = self.settings.strict || o.strict;
        b.trace_len = 0;
        b.disc = self.tray.clone();
        b.hdd = self.drive();
        b.hdd_scratch = o.hdd_scratch;
        b.cache = Some(o.cache.clone().unwrap_or_else(|| self.home.join("cache")));
        b
    }

    fn drive(&self) -> Option<PathBuf> {
        self.options.hdd.clone().or_else(|| self.settings.drive.as_ref().map(|d| self.home.join(d)))
    }

    fn ready(&self) -> bool {
        let b = self.boot();
        b.nand.exists() && b.keys.exists() && b.fuses.exists()
    }

    fn start(&mut self, resume: Option<PathBuf>) {
        if let Some(disc) = &self.tray {
            self.library.shelf.add(disc);
        }
        let card = self.card.clone().filter(|_| !self.settings.software && !self.options.software);
        let parallel = self.settings.parallel && !self.options.one_thread;
        self.told.clear();
        self.console.start(Launch { boot: self.boot(), resume, paused: self.options.paused, parallel, card, script: self.options.script.clone() });
        self.watch();
    }

    fn watch(&mut self) {
        self.page = Page::Watch;
        self.menu = false;
        self.moved = Instant::now();
    }

    fn say(&mut self, text: impl Into<String>, bad: bool) {
        self.toast = Some(Toast { text: text.into(), bad, since: Instant::now() });
    }

    fn keep_settings(&mut self) {
        self.settings.volume = self.sound.volume;
        // `--mute` is only for this once.
        self.settings.mute = self.sound.mute && !self.options.mute;
        let kept = if self.options.alone {
            // The rest is the launcher's.
            let (volume, mute) = (self.settings.volume, self.settings.mute);
            Settings::change(&self.home, |s| (s.volume, s.mute) = (volume, mute)).map(drop)
        } else {
            let mine = self.settings.clone();
            Settings::change(&self.home, |s| *s = Settings { view: s.view, ..mine }).map(drop)
        };
        if let Err(e) = kept {
            self.say(format!("The settings could not be kept. {e}"), true);
        }
    }

    /// What there is to see when the console is off.
    fn leave(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if self.options.alone {
            self.closing = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            self.act(ctx, frame, Act::Go(Page::Library));
        }
    }

    /// One quick save for each disc, since a state only fits the disc it was
    /// made with.
    fn quick(&self) -> PathBuf {
        let disc = self.disc_name().unwrap_or_else(|| "console".into());
        let name: String = disc.chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect();
        self.home.join("states").join(name + ".state")
    }

    fn disc_path(&self) -> Option<&Path> {
        self.tray.as_deref()
    }

    fn disc_name(&self) -> Option<String> {
        let p = self.disc_path()?;
        let title = self.library.shelf.entry(p).map(|e| e.title.clone());
        Some(title.unwrap_or_else(|| p.file_stem().unwrap_or_default().to_string_lossy().into_owned()))
    }

    fn act(&mut self, ctx: &egui::Context, frame: &eframe::Frame, act: Act) {
        match act {
            Act::Go(p) => {
                if p == Page::Setup {
                    self.setup = Setup::new(&self.home);
                }
                self.set_fullscreen(ctx, false);
                self.page = p;
                self.options_page.leave();
                self.look_at_drives(ctx);
            }
            Act::Watch => self.watch(),
            Act::Start(disc) => {
                if !self.ready() {
                    self.page = Page::Setup;
                    return self.say("Set up your console first.", false);
                }
                if self.drives.busy() {
                    self.page = Page::Drives;
                    return self.say("Wait until the hard drive is done.", false);
                }
                self.tray = disc;
                self.start(None);
                if self.settings.fullscreen {
                    self.set_fullscreen(ctx, true);
                }
            }
            Act::StartTray => self.act(ctx, frame, Act::Start(self.tray.clone())),
            Act::AskStop => self.question = Some(Question::Stop),
            Act::AskRestart => self.question = Some(Question::Restart),
            Act::TogglePause => {
                self.console.send(if self.console.snap.state == RunState::Paused { Cmd::Run } else { Cmd::Pause });
            }
            Act::PickDisc => {
                self.picking_disc = Some(job::pick_files(ctx, frame, "Disc image", &[("Disc images", &["iso"])]));
            }
            Act::Insert(p) => {
                self.library.shelf.add(&p);
                if self.console.on() {
                    self.console.send(Cmd::Disc(Some(p.clone())));
                    self.watch();
                }
                self.tray = Some(p);
            }
            Act::TakeOut => {
                self.tray = None;
                self.console.send(Cmd::Disc(None));
            }
            Act::Eject => self.console.send(Cmd::Eject),
            Act::Save => {
                let to = self.quick();
                match std::fs::create_dir_all(to.parent().unwrap_or(&self.home)) {
                    Ok(()) => self.console.send(Cmd::Save(to)),
                    Err(e) => self.say(format!("Could not save. {}: {e}", to.display()), true),
                }
            }
            Act::Load => {
                let from = self.quick();
                if !from.exists() {
                    return self.say("There is no quick save for this disc yet. F5 makes one.", false);
                }
                if self.console.trouble().is_some() {
                    self.start(Some(from));
                } else {
                    self.console.send(Cmd::Load(from));
                }
            }
            Act::Cover => self.take_cover(ctx),
            Act::Attach(drive) => {
                self.settings.drive = drive.map(|d| d.strip_prefix(&self.home).map(Path::to_path_buf).unwrap_or(d));
                self.options.hdd = None;
                self.keep_settings();
                self.look_at_drives(ctx);
            }
            Act::Forget(drive) => {
                self.settings.drives.retain(|d| self.home.join(d) != drive);
                self.keep_settings();
                self.look_at_drives(ctx);
            }
            Act::Reveal(path) => shelf::reveal(&path),
            Act::Open(folder) => shelf::open_folder(&folder),
            Act::LookAgain => self.library.look(ctx, &self.home, &self.settings),
            Act::Say(text, bad) => self.say(text, bad),
            Act::Fullscreen => self.set_fullscreen(ctx, !self.fullscreen),
            Act::Stats => self.options.stats = self.options.stats.next(),
            Act::Developer => {
                self.developer ^= true;
                self.page = Page::Watch;
            }
            Act::Keep => self.keep_settings(),
        }
    }

    fn look_at_drives(&mut self, ctx: &egui::Context) {
        if self.page == Page::Drives {
            self.drives.look(ctx, &self.home, &self.settings, self.drive().as_deref());
        }
    }

    /// Give a new console a hard drive, if there is none around.
    fn first_drive(&mut self) {
        if self.drive().is_none() && !self.home.join("drives").exists() {
            match drives::make(&self.home, "Hard drive", drives::USUAL) {
                Ok(d) => {
                    self.settings.drive = d.strip_prefix(&self.home).ok().map(Path::to_path_buf);
                    self.keep_settings();
                }
                Err(e) => self.say(format!("Your console is set up, but its hard drive could not be made. {e}"), true),
            }
        }
    }

    /// Ask the console now and then what the game in it is called, if only its
    /// file has given it a name.
    fn learn_name(&mut self) {
        if let Some((id, rx)) = &self.naming
            && let Ok((name, picture)) = rx.try_recv()
        {
            let id = *id;
            self.naming = None;
            let learned = self.library.shelf.learn(&self.home, id, name, &picture);
            self.library.forget_pictures();
            if let Err(e) = learned {
                self.say(format!("The game's name could not be kept. {e}"), true);
            }
        }
        let nameless = self.disc_path().and_then(|p| self.library.shelf.nameless(p));
        let Some(id) = nameless.filter(|_| self.console.running() && self.asked_name.elapsed() > Duration::from_secs(5)) else { return };
        let (tx, rx) = std::sync::mpsc::channel();
        self.asked_name = Instant::now();
        self.naming = Some((id, rx));
        self.console.send(Cmd::Name(id, tx));
    }

    fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        if self.fullscreen != on {
            self.fullscreen = on;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
        }
    }

    /// Whether the app closes by itself.
    fn unattended(&self) -> bool {
        self.options.snap.is_some() || self.options.bench.is_some()
    }

    fn take_cover(&mut self, ctx: &egui::Context) {
        let Some(e) = self.disc_path().and_then(|p| self.library.shelf.entry(p)).cloned() else {
            return self.say("There is no game in the drive.", false);
        };
        let file = shelf::cover_file(&self.home, &e);
        let shown = self.console.shown_at;
        let scale = ctx.pixels_per_point();
        let (tx, rx) = std::sync::mpsc::channel();
        let again = ctx.clone();
        ctx.request_screenshot(move |img| {
            let r = shown.unwrap_or(Rect::ZERO);
            let saved = save_part(&img, r, scale, &file);
            let _ = tx.send(saved);
            again.request_repaint();
        });
        self.console.cover = Some(rx);
        self.menu = false;
        self.moved = Instant::now() - Duration::from_secs(60);
    }

    fn hotkeys(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if self.question.is_some() {
            return;
        }
        let pressed = |k: Key| ctx.input(|i| i.key_pressed(k));
        let on = self.console.on();
        let mut acts = Vec::new();
        for (key, can, act) in [
            (Key::F3, on, Act::Stats),
            (Key::F5, on, Act::Save),
            (Key::F8, on, Act::TogglePause),
            (Key::F9, on, Act::Load),
            (Key::F11, true, Act::Fullscreen),
            (Key::F12, on, Act::Developer),
        ] {
            if can && pressed(key) {
                acts.push(act);
            }
        }
        if pressed(Key::Escape) && self.page == Page::Watch {
            if self.menu && !self.options.alone {
                acts.push(Act::Go(Page::Library));
            } else {
                self.menu ^= true;
                self.moved = Instant::now() - Duration::from_secs(60);
            }
        }
        for a in acts {
            self.act(ctx, frame, a);
        }
    }

    fn dropped(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let paths: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if paths.is_empty() {
            return;
        }
        let disc = paths.iter().find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("iso")));
        match disc {
            Some(d) if self.ready() => self.act(ctx, frame, Act::Insert(d.clone())),
            _ if self.options.alone => self.say("Only a disc image (.iso) can go in here.", false),
            _ if self.page == Page::Drives => {
                if self.drives.take(ctx, &self.home, &mut self.settings, paths) {
                    self.keep_settings();
                    self.look_at_drives(ctx);
                }
            }
            _ => {
                if self.page != Page::Setup {
                    self.act(ctx, frame, Act::Go(Page::Setup));
                }
                self.setup.take(ctx, paths);
            }
        }
    }

    /// Hand the controls to the console, but only while its picture has the
    /// user's attention.
    fn drive_controller(&mut self, ctx: &egui::Context) {
        let read = self.input.read(ctx, &self.settings);
        self.held_now = read;
        let attends = self.page == Page::Watch && self.question.is_none() && !self.menu;
        if attends {
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        let now = if attends { read } else { Controls::default() };
        if now != self.controls {
            self.controls = now;
            self.console.send(Cmd::Controls(now));
        }
    }

    fn header(&mut self, ui: &mut Ui) -> Option<Page> {
        let mut to = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new("xbox-eos").font(theme::title(15.0)));
            ui.add_space(14.0);
            for (page, name) in [(Page::Library, "Library"), (Page::Drives, "Hard drives"), (Page::Setup, "Console"), (Page::Settings, "Settings")] {
                let here = self.page == page;
                let text = RichText::new(name).font(if here { theme::bold(14.0) } else { egui::FontId::proportional(14.0) });
                let r = ui.add(egui::Button::new(text.color(if here { INK } else { MUTED })).frame(false));
                ui.add_space(6.0);
                if here {
                    let y = r.rect.bottom() - 1.0;
                    ui.painter().hline(r.rect.x_range().shrink(14.0), y, egui::Stroke::new(2.0, theme::accent()));
                }
                if r.clicked() {
                    to = Some(page);
                }
            }
        });
        to
    }

    /// `covered` is how much of the top the bar lies over.
    fn watch_page(&mut self, ui: &mut Ui, frame: &eframe::Frame, covered: f32) {
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, Color32::BLACK);
        let paused = self.console.snap.state == RunState::Paused;
        let dim = if paused || self.menu && !self.options.alone { 0.55 } else { 1.0 };
        if self.console.trouble().is_some() {
            self.console.paint(ui, rect, 0.2);
            self.trouble(ui, frame);
            return;
        }
        self.console.shown_at = self.console.paint(ui, rect, dim);
        if let Some(m) = self.console.meter() {
            crate::perf::draw(ui.painter(), rect.with_min_y(rect.top() + covered), self.options.stats, &m);
        }
        if self.console.shown_at.is_none() {
            self.starting(ui, rect);
        } else if paused {
            let p = ui.painter();
            p.rect_filled(Rect::from_center_size(rect.center(), vec2(64.0, 64.0)), theme::CORNER, GROUND);
            theme::icon(p, Rect::from_center_size(rect.center(), vec2(24.0, 24.0)), theme::Icon::Pause, INK);
        }
    }

    /// While the console has no picture yet: how far its start is.
    fn starting(&mut self, ui: &Ui, rect: Rect) {
        const ART: f32 = 72.0;
        const TRACK: f32 = 240.0;
        let ctx = ui.ctx();
        let disc = self.disc_path().map(Path::to_path_buf);
        let picture = disc.and_then(|d| self.library.picture(ctx, &self.home, &d));
        let p = ui.painter();
        p.rect_filled(rect, 0.0, GROUND);
        let (x, y) = (rect.center().x, rect.center().y - 60.0);
        let art = Rect::from_center_size(pos2(x, y - ART * 0.5), vec2(ART, ART));
        match picture {
            Some(t) => {
                let size = t.size_vec2();
                let shown = Rect::from_center_size(art.center(), size * (ART / size.max_elem()));
                p.image(t.id(), shown, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            None => {
                p.rect_stroke(art, theme::CORNER, egui::Stroke::new(1.0, LINE), egui::StrokeKind::Inside);
                theme::icon(p, art.shrink(24.0), if self.tray.is_some() { theme::Icon::Disc3 } else { theme::Icon::Gamepad2 }, MUTED);
            }
        }
        let centred = |y: f32, text: &str, font: egui::FontId, color: Color32| {
            theme::paint_text(p, pos2(x, y), Align2::CENTER_TOP, text, font, color, rect.width() - 40.0);
        };
        let game = self.disc_name();
        centred(y + 20.0, game.as_deref().unwrap_or("Console"), theme::title(20.0), INK);

        let s = &self.console.snap;
        let steps = machine::JOURNEY.len();
        let reached = machine::JOURNEY.iter().rposition(|j| j.0.is_none_or(|st| s.stages.iter().any(|x| x.1 == st))).unwrap_or(0);
        let doing = match machine::JOURNEY[reached].0 {
            Some(Stage::Title) => "Opening the dashboard",
            Some(Stage::Kernel | Stage::Hypervisor) => "Starting the system software",
            _ => "Waking up the hardware",
        };
        centred(y + 50.0, doing, egui::FontId::proportional(13.0), MUTED);
        let step = TRACK / steps as f32;
        for i in 0..steps {
            let lit = ctx.animate_bool_with_time(egui::Id::unique(("step", i)), i <= reached, 0.3);
            let at = Rect::from_min_size(pos2(x - TRACK * 0.5 + i as f32 * step, y + 84.0), vec2(step - 3.0, 3.0));
            p.rect_filled(at, 0.0, LINE.lerp_to_gamma(theme::accent(), lit));
        }
        // The console does not start a disc by itself.
        if game.is_some() {
            let keys = CONTROLS[0].keys(&self.settings).into_iter().map(input::key_name).collect::<Vec<_>>().join(" or ");
            let keys = if keys.is_empty() { String::new() } else { format!(" ({keys})") };
            centred(y + 112.0, &format!("When the dashboard is there, press A{keys} to play"), egui::FontId::proportional(13.0), INK);
        }
    }

    fn trouble(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let Some(why) = self.console.trouble().map(str::to_string) else { return };
        let (title, text) = explain(&why, self.console.never_started());
        let ctx = ui.ctx().clone();
        let mut acts = Vec::new();
        let width = (ui.available_width() - 60.0).min(620.0);
        let top = (ui.available_height() * 0.5 - 190.0).max(20.0);
        ui.add_space(top);
        ui.vertical_centered(|ui| {
            ui.set_max_width(width);
            egui::Frame::new().fill(theme::PANEL).corner_radius(theme::CORNER).inner_margin(24).show(ui, |ui| {
                ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(title).font(theme::title(20.0)));
                    ui.label(text);
                    egui::CollapsingHeader::new(small("Details")).id_salt("details").show(ui, |ui| {
                        ui.label(RichText::new(&why).monospace().color(MUTED));
                        if ui.button("Copy").clicked() {
                            ctx.copy_text(why.clone());
                        }
                    });
                    ui.add_space(10.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(theme::primary("Start again")).clicked() {
                            acts.push(Act::StartTray);
                        }
                        if self.quick().exists() && ui.button("Load the quick save").clicked() {
                            acts.push(Act::Load);
                        }
                        if self.console.never_started() && !self.options.alone && ui.button("Look at the console's files").clicked() {
                            acts.push(Act::Go(Page::Setup));
                        }
                        if ui.button("Turn it off").clicked() {
                            self.console.stop();
                            self.leave(&ctx, frame);
                        }
                    });
                });
            });
        });
        for a in acts {
            self.act(&ctx, frame, a);
        }
    }

    fn ask(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let Some(q) = self.question else { return };
        let (title, yes) = match q {
            Question::Close if self.options.alone => ("Turn the console off?", "Turn it off"),
            Question::Stop => ("Turn the console off?", "Turn it off"),
            Question::Restart => ("Restart the console?", "Restart it"),
            Question::Close => ("Close xbox-eos?", "Turn it off and close"),
        };
        let mut answer = None;
        let shown = theme::dialog(&ctx.global_style(), "question").show(ctx, |ui| {
            ui.set_width(400.0);
            ui.label(RichText::new(title).font(theme::title(18.0)));
            ui.label(muted("Whatever the game has not saved is lost."));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.add(theme::primary(yes)).clicked() {
                    answer = Some(true);
                }
                if ui.button("Keep playing").clicked() {
                    answer = Some(false);
                }
            });
        });
        if shown.should_close() {
            answer = Some(false);
        }
        let Some(yes) = answer else { return };
        self.question = None;
        if !yes {
            return;
        }
        match q {
            Question::Stop => {
                self.console.stop();
                self.leave(ctx, frame);
            }
            Question::Restart => self.act(ctx, frame, Act::StartTray),
            Question::Close => {
                self.closing = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
    }

    fn toast(&mut self, ctx: &egui::Context) {
        let Some(t) = &self.toast else { return };
        let stay = Duration::from_secs(if t.bad { 9 } else { 4 });
        let Some(left) = stay.checked_sub(t.since.elapsed()) else {
            self.toast = None;
            return;
        };
        ctx.request_repaint_after(left);
        let foot = if self.page == Page::Watch { 0.0 } else { bar::HEIGHT };
        let at = egui::Area::new(egui::Id::unique("toast")).anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -foot - 16.0));
        let r = at.order(egui::Order::Tooltip).show(ctx, |ui| {
            let edge = egui::Stroke::new(1.0, if t.bad { BAD } else { LINE });
            egui::Frame::new().fill(theme::RAISED).stroke(edge).corner_radius(theme::CORNER).inner_margin(egui::Margin::symmetric(14, 10)).show(ui, |ui| {
                ui.set_max_width(560.0_f32.min(ctx.content_rect().width() - 80.0));
                ui.label(&t.text);
            });
        });
        if r.response.interact(Sense::click()).clicked() {
            self.toast = None;
        }
    }

    fn screenshot(&mut self, ctx: &egui::Context) {
        let Some((path, after)) = self.options.snap.clone() else { return };
        ctx.request_repaint_after(Duration::from_millis(200));
        if self.snapped || self.t0.elapsed().as_secs_f32() < after {
            return;
        }
        self.snapped = true;
        let again = ctx.clone();
        ctx.request_screenshot(move |img| {
            let whole = Rect::from_min_size(pos2(0.0, 0.0), vec2(img.size[0] as f32, img.size[1] as f32));
            match save_part(&img, whole, 1.0, Path::new(&path)) {
                Ok(()) => println!("saved {path}"),
                Err(e) => eprintln!("{e}"),
            }
            again.send_viewport_cmd(egui::ViewportCommand::Close);
            again.request_repaint();
        });
    }
}

/// Save the part of a screenshot at `r`, given in points of `scale` pixels.
fn save_part(img: &egui::ColorImage, r: Rect, scale: f32, to: &Path) -> Result<(), String> {
    let [w, h] = img.size;
    let clamp = |v: f32, most: usize| ((v * scale).round().max(0.0) as usize).min(most);
    let (x0, x1, y0, y1) = (clamp(r.left(), w), clamp(r.right(), w), clamp(r.top(), h), clamp(r.bottom(), h));
    let bytes: Vec<u8> = (y0..y1).flat_map(|y| &img.pixels[y * w + x0..y * w + x1]).flat_map(|c| c.to_array()).collect();
    let picture = image::RgbaImage::from_raw((x1 - x0) as u32, (y1 - y0) as u32, bytes).filter(|p| p.width() * p.height() > 0);
    let picture = picture.ok_or("there is no picture")?;
    std::fs::create_dir_all(to.parent().unwrap_or(Path::new("."))).map_err(|e| e.to_string())?;
    picture.save(to).map_err(|e| format!("{}: {e}", to.display()))
}

/// Why a quick save or a disc was turned down.
fn plain(why: &str) -> String {
    let text = if why.contains("written to since") {
        "This quick save does not fit any more. The console has written to its hard drive since, and going back would damage what is on it."
    } else if why.contains("another hard drive") {
        "This quick save was made with another hard drive in the console."
    } else {
        return why.into();
    };
    text.into()
}

/// The emulator's reason in words for someone who wants to play.
fn explain(why: &str, never_started: bool) -> (&'static str, String) {
    let has = |s: &str| why.contains(s);
    if never_started {
        let text = if has("in use by another emulator") {
            "Its hard drive is in use by another window of xbox-eos. Turn that console off first, or attach another drive."
        } else if has("onebl_key") || has("CB is not decrypted") {
            "The 1BL key is missing or wrong, so the first bootloader stays closed."
        } else if has("os error 2") || has("os error 3") {
            "One of its files is not where it was."
        } else {
            "One of its files cannot be used."
        };
        return ("The console could not start", text.into());
    }
    let text = if has("unimplemented") || has("unsupported") {
        "It came to something xbox-eos cannot do yet. Starting again may help, but the same place will probably stop it again."
    } else if has("bus fault") {
        "The console used a part of its hardware that is not emulated yet, and xbox-eos is set to stop at that."
    } else if has("every thread suspended") {
        "All of the console's processors went to sleep, as they do when its software shuts it down."
    } else {
        "xbox-eos itself broke down. This is a fault in xbox-eos, not in your files."
    };
    ("The console has stopped", text.into())
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.screenshot(&ctx);
        self.console.update(&ctx, frame, &self.sound.queue);
        self.sound.update();
        if let (Some(b), Some(mut m)) = (&mut self.options.bench, self.console.meter()) {
            b.update(&ctx, self.t0, &mut m);
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.console.running() && !self.closing && !self.unattended() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.question = Some(Question::Close);
        }
        self.library.update();
        if std::mem::replace(&mut self.held, self.console.holds_drives()) != self.held {
            self.look_at_drives(&ctx);
        }
        self.learn_name();
        self.dropped(&ctx, frame);
        self.hotkeys(&ctx, frame);
        self.drive_controller(&ctx);
        if let Some(p) = job::take(&mut self.picking_disc).and_then(|p| p.into_iter().next()) {
            self.act(&ctx, frame, Act::Insert(p));
        }
        if let Some(saved) = self.console.cover.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.console.cover = None;
            self.library.forget_pictures();
            match saved {
                Ok(()) => self.say("The library shows this picture now.", false),
                Err(e) => self.say(format!("The picture could not be kept: {e}."), true),
            }
        }
        if self.console.snap.message != self.told {
            self.told = self.console.snap.message.clone();
            if !self.told.is_empty() {
                let bad = !["saved", "resumed", "inserted"].iter().any(|w| self.told.starts_with(w));
                let text = match self.told.split_whitespace().next() {
                    Some("saved") => "Saved. F9 comes back to this moment.".into(),
                    Some("resumed") => "Back at the saved moment.".into(),
                    Some("inserted") => format!("{} is in the drive.", self.disc_name().unwrap_or_default()),
                    _ => plain(&self.told),
                };
                self.say(text, bad);
            }
        }
        if ctx.input(|i| i.pointer.delta() != vec2(0.0, 0.0) || i.pointer.any_down()) {
            self.moved = Instant::now();
        }

        let watching = self.page == Page::Watch && self.console.on();
        if self.page == Page::Watch && !watching {
            if self.options.alone {
                return;
            }
            self.page = Page::Library;
        }
        let called = self.disc_name().filter(|_| self.console.on());
        if called != self.called {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(called.clone().unwrap_or_else(|| "xbox-eos".into())));
            self.called = called;
        }
        let mut acts = Vec::new();
        if watching && !self.developer {
            const LINGER: Duration = Duration::from_millis(2500);
            let rect = ui.max_rect();
            let awake = self.moved.elapsed() < LINGER;
            if awake {
                ctx.request_repaint_after(LINGER - self.moved.elapsed());
            }
            let held = self.console.cover.is_some();
            let show = !held && (awake || self.menu || !self.console.running() || egui::Popup::is_any_open(&ctx));
            let t = ctx.animate_bool_with_time(egui::Id::unique("bar"), show, 0.12);
            let covered = bar::HEIGHT * t;
            egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| self.watch_page(ui, frame, covered));
            if t > 0.0 {
                let at = Rect::from_min_size(pos2(rect.left(), rect.top() + covered - bar::HEIGHT), vec2(rect.width(), bar::HEIGHT));
                let area = egui::Area::new(egui::Id::unique("bar over the picture")).fixed_pos(at.min).constrain(false);
                area.show(&ctx, |ui| {
                    ui.set_min_size(at.size());
                    ui.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| acts = self.bar(ui, true));
                });
            } else {
                ctx.set_cursor_icon(egui::CursorIcon::None);
            }
        } else {
            let side = if watching { egui::Panel::top("bar") } else { egui::Panel::bottom("bar") };
            side.exact_size(bar::HEIGHT).frame(egui::Frame::new()).show(ui, |ui| acts = self.bar(ui, watching));
            if watching {
                self.developer_view(ui, frame);
            } else {
                let top = egui::Frame::new().fill(GROUND).inner_margin(egui::Margin::symmetric(24, 12));
                if let Some(p) = egui::Panel::top("header").frame(top).show(ui, |ui| self.header(ui)).inner {
                    acts.push(Act::Go(p));
                }
                egui::CentralPanel::default().frame(egui::Frame::new().fill(GROUND)).show(ui, |ui| match self.page {
                    Page::Setup => {
                        if self.setup.show(ui, frame, &self.home) {
                            self.say("Your console is set up. Start it, or add your games.", false);
                            self.first_drive();
                            acts.push(Act::Go(Page::Library));
                        }
                    }
                    Page::Drives => {
                        let (drive, on) = (self.drive(), self.console.holds_drives());
                        acts.extend(self.drives.show(ui, frame, &self.home, &mut self.settings, drive.as_deref(), on));
                    }
                    Page::Settings => {
                        let world = options::World {
                            home: &self.home,
                            settings: &mut self.settings,
                            sound: &mut self.sound,
                            input: &self.input,
                            controls: &self.held_now,
                            card: self.card.as_ref().map(|c| c.name.as_str()),
                            on: self.console.on(),
                        };
                        acts.extend(self.options_page.show(ui, frame, world));
                    }
                    _ => acts.extend(self.library.show(ui, frame, &self.home, &mut self.settings, self.console.on())),
                });
            }
        }
        for a in acts {
            self.act(&ctx, frame, a);
        }
        self.ask(&ctx, frame);
        self.toast(&ctx);
    }

    fn on_exit(&mut self) {
        self.console.stop();
        self.console.wait();
    }
}

impl App {
    fn bar(&mut self, ui: &mut Ui, watching: bool) -> Vec<Act> {
        let (disc, gamepad) = (self.disc_name(), self.input.gamepad());
        let drive = self.drive().map(|d| d.file_stem().unwrap_or_default().to_string_lossy().into_owned());
        let ready = self.ready();
        let facts = bar::Facts {
            console: &self.console,
            disc: disc.as_deref(),
            drive: drive.as_deref(),
            gamepad: gamepad.as_deref(),
            watching,
            alone: self.options.alone,
            ready,
            fullscreen: self.fullscreen,
        };
        bar::show(ui, &facts, &mut self.sound)
    }

    fn developer_view(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let side = egui::Frame::new().fill(GROUND).inner_margin(12);
        let time = self.t0.elapsed().as_secs_f32();
        egui::Panel::top("machine").frame(egui::Frame::new().fill(GROUND).inner_margin(12)).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.machine_inside, false, "Picture");
                ui.selectable_value(&mut self.machine_inside, true, "Processor");
            });
            machine::top(ui, &self.console.snap, time, |c| self.console.send(c));
        });
        egui::Panel::left("signals").default_size(270.0).frame(side).show(ui, |ui| machine::left(ui, &self.console.snap));
        egui::Panel::right("devices").default_size(340.0).frame(side).show(ui, |ui| machine::right(ui, &self.console.snap));
        egui::CentralPanel::default().frame(egui::Frame::new().fill(GROUND)).show(ui, |ui| {
            if self.machine_inside {
                machine::center(ui, &self.console.snap);
            } else {
                self.watch_page(ui, frame, 0.0);
            }
        });
    }
}
