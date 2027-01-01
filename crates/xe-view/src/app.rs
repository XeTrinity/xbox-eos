//! The console's window: its picture, the bar over it, and what the user can do
//! there. The launcher has the rest.

use std::cell::OnceCell;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, Key, Rect, RichText, Sense, TextureHandle, Ui, pos2, vec2};
use xe_boot::about::About;
use xe_boot::controls::{CONTROLS, key_label};
use xe_boot::drives::Refused;
use xe_boot::region::Region;
use xe_boot::settings::{self, Settings};
use xe_boot::shelf::{self, Shelf};
use xe_boot::{BootConfig, consoles, drives};
use xe_gpu::host::Card;
use xe_machine::disc::Disc;
use xe_machine::disk_image::DiskImage;
use xe_machine::smc::{EJECT_BUTTON, Power};
use xe_machine::{Stage, menu};
use xe_probe::Recording;

use crate::bar;
use crate::console::{Console, Launch};
use crate::input::{Controls, Input};
use crate::job::{self, Job, Picked};
use crate::memory::Memory;
use crate::mouse::Mouse;
use crate::overlay::Overlay;
use crate::remote::{Order, Remote};
use crate::sound::Sound;
use crate::step::Step;
use crate::theme::{self, BAD, GROUND, INK, LINE, MUTED, muted, small};
use crate::timeline::{self, Timeline};
use crate::worker::{Cmd, RunState};
use crate::{Options, machine};

/// What the user asked for.
pub enum Act {
    AskStop,
    AskRestart,
    AskRestartByEject,
    /// Start the console anew with what is in the drive.
    Start,
    TogglePause,
    PickDisc,
    Insert(PathBuf),
    TakeOut,
    Eject,
    /// See which USB drives there are to connect.
    LookForDrives,
    PickDrive,
    Connect(PathBuf),
    Disconnect(PathBuf),
    Save,
    Load,
    Cover,
    Fullscreen,
    /// Show more or less about the frames.
    Stats,
    Record,
    Developer,
    /// The volume changed; keep it.
    Keep,
}

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Picture,
    Processor,
    Timeline,
}

#[derive(Clone, Copy, PartialEq)]
enum Question {
    Stop,
    Restart,
    RestartByEject,
}

/// A USB drive to plug in or to pull out.
struct Change {
    drive: PathBuf,
    plug: bool,
    /// Whether the launcher wants to know what came of it.
    ordered: bool,
    /// Since when the drive was found in use.
    waits: Option<Instant>,
}

/// How long to wait for a drive that is in use. The launcher looks into all that are free
/// after each change.
const PATIENCE: Duration = Duration::from_secs(2);

struct Toast {
    text: String,
    bad: bool,
    /// Good news that came while this warning was up.
    news: Option<String>,
    since: Instant,
}

impl Toast {
    /// How long it is shown. A long one takes longer to read.
    fn stay(&self) -> Duration {
        Duration::from_secs(if self.bad { 9.max(self.text.len() as u64 / 12) } else { 4 })
    }
}

pub struct App {
    home: PathBuf,
    settings: Settings,
    options: Options,
    card: Result<Card, String>,
    console: Console,
    sound: Sound,
    input: Input,
    mouse: Mouse,
    page_shown: menu::Shown,
    /// What the console was told last.
    controls: Controls,
    shelf: Shelf,
    /// The picture of the game that is in the drive when the console starts.
    art: Option<TextureHandle>,
    tray: Option<PathBuf>,
    /// The USB drives in the console.
    usb: Vec<PathBuf>,
    /// Those that the settings have in it, but its dashboard cannot read.
    left_out: Vec<PathBuf>,
    /// Whether the command line named the drives. The settings then have no say.
    named_drives: bool,
    /// The USB drives there are besides, as of the last look.
    spare: Vec<PathBuf>,
    changes: VecDeque<Change>,
    /// The one that the console is at. Its end of the channel goes when it is done.
    changing: Option<(Change, Receiver<()>)>,
    picking_disc: Option<Picked>,
    picking_drive: Option<Picked>,
    question: Option<Question>,
    /// What turns the console on, if not the power button.
    cause: Option<u8>,
    toast: Option<Toast>,
    /// What consoles warn of. It is there before them, and they can come and go.
    warnings: (Sender<String>, Receiver<String>),
    /// The dashboard, if it had to be read from the console's files since the start.
    read_dashboard: OnceCell<Option<u16>>,
    /// The last message of the emulator that was shown.
    told: Arc<str>,
    overlay: Overlay,
    measured: Instant,
    recording: Option<Job<(Timeline, Result<PathBuf, String>)>>,
    timeline: Option<Timeline>,
    developer: bool,
    page: Page,
    /// Whether the bar stays over the picture.
    menu: bool,
    fullscreen: bool,
    moved: Instant,
    t0: Instant,
    snapped: bool,
    closing: bool,
    naming: Option<(u32, Receiver<(String, Vec<u8>)>)>,
    remote: Option<Remote>,
    asked_name: Instant,
    /// What the window is called.
    called: Option<String>,
}

fn texture(ctx: &egui::Context, png: &[u8]) -> Option<TextureHandle> {
    let i = image::load_from_memory_with_format(png, image::ImageFormat::Png).ok()?.into_rgba8();
    let image = egui::ColorImage::from_rgba_unmultiplied([i.width() as usize, i.height() as usize], &i);
    Some(ctx.load_texture("cover", image, egui::TextureOptions::LINEAR))
}

impl App {
    pub fn new(cc: &eframe::CreationContext, options: Options, card: Result<Card, String>, step: Arc<Step>) -> Self {
        let ctx = &cc.egui_ctx;
        step.open(ctx);
        theme::install(ctx);
        let home = options.home.clone();
        let (settings, trouble) = Settings::load(&home);
        theme::set_accent(ctx, settings.accent);
        let mut sound = Sound::new(settings.mute || options.mute);
        sound.volume = settings.volume;
        let mut app = App {
            card,
            console: Console::new(step),
            sound,
            input: Input::new(&settings),
            mouse: Mouse::new(settings.mouse),
            page_shown: menu::Shown::default(),
            controls: Controls::default(),
            shelf: Shelf::empty(&home),
            art: None,
            tray: options.disc.clone(),
            usb: Vec::new(),
            left_out: Vec::new(),
            named_drives: options.hdd.is_some() || !options.usb.is_empty(),
            spare: Vec::new(),
            changes: VecDeque::new(),
            changing: None,
            picking_disc: None,
            picking_drive: None,
            question: None,
            cause: options.eject.then_some(EJECT_BUTTON),
            toast: None,
            warnings: channel(),
            read_dashboard: OnceCell::new(),
            told: Arc::default(),
            overlay: Overlay::default(),
            measured: Instant::now(),
            recording: None,
            timeline: None,
            developer: options.developer,
            page: Page::Picture,
            menu: false,
            fullscreen: false,
            moved: Instant::now(),
            t0: Instant::now(),
            snapped: false,
            closing: false,
            naming: None,
            remote: options.remote.then(|| Remote::new(ctx)),
            asked_name: Instant::now(),
            called: None,
            home,
            settings,
            options,
        };
        if let Some(t) = trouble {
            app.say(t, true);
        }
        app.set_fullscreen(ctx, app.settings.fullscreen);
        app.start(ctx, app.options.resume.clone());
        app
    }

    /// The system update that the console starts from, if it does.
    fn update(&self) -> Option<PathBuf> {
        let o = &self.options;
        if o.update.is_some() || o.nand.is_some() { o.update.clone() } else { self.settings.update(&self.home) }
    }

    /// The region of a console that starts from an update. While one is on, it
    /// is the one it was started with.
    fn region(&self) -> Region {
        self.options.region.unwrap_or(self.settings.region)
    }

    /// Where the files of the console are, unless the command line names
    /// others.
    fn boot(&self) -> BootConfig {
        let mut b = BootConfig::chosen(&self.home, &self.settings);
        let o = &self.options;
        for (to, from) in [(&mut b.nand, &o.nand), (&mut b.keys, &o.keys), (&mut b.fuses, &o.fuses)] {
            if let Some(f) = from {
                *to = f.clone();
            }
        }
        b.update = self.update();
        b.region = self.region();
        b.strict = o.strict;
        b.cause = self.cause;
        b.trace_len = 0;
        b.disc = self.tray.clone();
        b.play = o.play;
        b.hdd = self.drive();
        b.usb = self.usb.clone();
        b.hdd_scratch = o.hdd_scratch;
        b.fast_drives = o.fast_drives || self.settings.fast_drives;
        b.cache = Some(o.cache.clone().unwrap_or_else(|| self.home.join("cache")));
        b
    }

    fn obey(&mut self, ctx: &egui::Context) {
        let Some(mut remote) = self.remote.take() else { return };
        while let Some(order) = remote.next() {
            match order {
                Order::Pause => self.console.send(Cmd::Pause),
                Order::Run => self.console.send(Cmd::Run),
                Order::Restart => self.restart(ctx, None),
                Order::Off => self.leave(ctx),
                Order::Connect(drive) => self.changes.push_back(Change { drive, plug: true, ordered: true, waits: None }),
                Order::Disconnect(drive) => self.changes.push_back(Change { drive, plug: false, ordered: true, waits: None }),
            }
        }
        remote.tell(&self.console);
        self.remote = Some(remote);
    }

    fn drive(&self) -> Option<PathBuf> {
        self.options.hdd.clone().or_else(|| self.settings.attached(&self.home))
    }

    fn dashboard(&self) -> Option<u16> {
        let named = self.options.update.is_some() || self.options.nand.is_some();
        // To read it takes a while, and the window stands still.
        let read = || *self.read_dashboard.get_or_init(|| About::of_files(&self.boot())?.dashboard);
        self.settings.update.filter(|_| !named).or_else(read)
    }

    /// Change the USB drives, one after the other. The launcher opens a drive once it
    /// hears that it is out, so the console has to be done with it.
    fn change_drives(&mut self, ctx: &egui::Context) {
        if let Some((change, done)) = self.changing.take() {
            if done.try_recv() == Err(TryRecvError::Empty) {
                self.changing = Some((change, done));
                return ctx.request_repaint_after(Duration::from_millis(20));
            }
            // Before the launcher hears of it, which then uses the drive.
            self.spare = drives::spare_usb(&self.home);
            let what = if change.plug { "connected" } else { "disconnected" };
            if let Some(r) = &self.remote {
                r.say(&format!("{what} {}", change.drive.display()));
            }
            self.say(format!("{} is {what}.", drives::name(&change.drive)), false);
        }
        if self.changes.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(20));
        if self.console.about_to_start() {
            return;
        }
        let Some(mut change) = self.changes.pop_front() else { return };
        let (tx, done) = channel();
        let drive = change.drive.clone();
        let ready = match change.plug {
            true => self.plug(&drive).map(|image| Cmd::PlugDrive(Box::new(image), tx)),
            false => self.pull(&drive).map(|()| Cmd::PullDrive(drive, tx)),
        };
        match ready {
            Ok(cmd) => {
                self.console.send(cmd);
                self.changing = Some((change, done));
            }
            Err(Refused { in_use: true, .. }) if change.waits.get_or_insert_with(Instant::now).elapsed() < PATIENCE => {
                self.changes.push_front(change);
            }
            Err(Refused { why, .. }) => {
                if let Some(r) = self.remote.as_ref().filter(|_| change.ordered) {
                    r.say(&format!("refused {}", why.replace('\n', " ")));
                }
                self.say(why, true);
            }
        }
    }

    fn not_the_hard_drive(&self, drive: &Path) -> Result<(), String> {
        if self.drive().is_some_and(|d| d == drive) {
            return Err(format!("{} is the hard drive. Turn the console off to change that.", drives::name(drive)));
        }
        Ok(())
    }

    fn plug(&mut self, drive: &Path) -> Result<DiskImage, Refused> {
        self.not_the_hard_drive(drive)?;
        let keep = (!self.named_drives).then_some(self.home.as_path());
        let image = drives::plug(drive, &self.usb, self.options.hdd_scratch, keep, || self.dashboard())?;
        self.usb.push(drive.into());
        self.keep_drives();
        Ok(image)
    }

    fn pull(&mut self, drive: &Path) -> Result<(), Refused> {
        self.not_the_hard_drive(drive)?;
        if !self.usb.iter().chain(&self.left_out).any(|d| d == drive) {
            return Err(format!("{} is not connected.", drives::name(drive)).into());
        }
        if !self.named_drives {
            drives::disconnect(&self.home, drive)?;
        }
        self.usb.retain(|d| d != drive);
        self.left_out.retain(|d| d != drive);
        self.keep_drives();
        Ok(())
    }

    /// Have the console start with the same USB drives the next time.
    fn keep_drives(&mut self) {
        if self.named_drives {
            self.options.usb = self.usb.clone();
        } else {
            self.settings.usb = Settings::load(&self.home).0.usb;
        }
    }

    fn plug_drives(&mut self) {
        if self.named_drives {
            self.usb = self.options.usb.clone();
            return;
        }
        let (usb, left_out) = drives::plugged(&self.home, &self.settings, || self.dashboard());
        (self.usb, self.left_out) = (usb, left_out);
        if !self.left_out.is_empty() {
            let names: Vec<_> = self.left_out.iter().map(|d| drives::name(d)).collect();
            self.say(format!("Left out, as this dashboard cannot read it: {}", names.join(", ")), true);
        }
    }

    fn restart(&mut self, ctx: &egui::Context, cause: Option<u8>) {
        (self.question, self.cause) = (None, cause);
        self.toast = self.toast.take().filter(|t| t.bad).map(|t| Toast { news: None, ..t });
        self.start(ctx, None);
    }

    fn start(&mut self, ctx: &egui::Context, resume: Option<PathBuf>) {
        // The launcher may have another by now. A saved state fits only the old one.
        if resume.is_none()
            && let (now, None) = Settings::load(&self.home)
        {
            self.settings.region = now.region;
        }
        self.read_dashboard = OnceCell::new();
        self.plug_drives();
        if let Some(disc) = &self.tray {
            self.shelf.add(&self.home, &self.settings.folders, disc);
        }
        let game = self.tray.as_ref().and_then(|d| self.shelf.entry(d));
        self.art = game.and_then(|e| shelf::picture(&self.home, e)).and_then(|png| texture(ctx, &png));
        let card = if self.options.software { Ok(None) } else { self.card.clone().map(Some) };
        self.menu = false;
        self.moved = Instant::now();
        // The console before may still write to its own.
        self.page_shown = menu::Shown::default();
        self.console.start(Launch {
            boot: self.boot(),
            resume,
            paused: self.options.paused,
            parallel: !self.options.one_thread,
            card,
            script: self.options.script.clone(),
            menu: (self.settings.mouse != settings::Mouse::Off).then(|| self.page_shown.clone()),
            warn: self.warnings.0.clone(),
        });
    }

    /// Pass on what the emulator has said since the last time.
    fn hear(&mut self) {
        while let Ok(warning) = self.warnings.1.try_recv() {
            self.say(warning, true);
        }
        if Arc::ptr_eq(&self.console.snap.message, &self.told) {
            return;
        }
        self.told = self.console.snap.message.clone();
        if self.told.is_empty() {
            return;
        }
        let bad = !["saved", "resumed", "inserted"].iter().any(|w| self.told.starts_with(w));
        let text = match self.told.split_whitespace().next() {
            Some("saved") => "Saved. F9 comes back to this moment.".into(),
            Some("resumed") => "Back at the saved moment.".into(),
            Some("inserted") => format!("{} is in the drive.", self.disc_name().unwrap_or_default()),
            _ => plain(&self.told),
        };
        self.say(text, bad);
    }

    fn say(&mut self, text: impl Into<String>, bad: bool) {
        let text = text.into();
        let since = Instant::now();
        // A warning that is up is told only once, so nothing takes its place.
        self.toast = Some(match self.toast.take_if(|t| t.bad && t.since.elapsed() < t.stay()) {
            None => Toast { text, bad, news: None, since },
            Some(t) if !bad => Toast { news: Some(text), since, ..t },
            Some(t) if t.text.split("\n\n").any(|told| told == text) => Toast { since, ..t },
            Some(t) => Toast { text: format!("{}\n\n{text}", t.text), since, ..t },
        });
    }

    /// Keep the volume. The rest of the settings is the launcher's.
    fn keep_settings(&mut self) {
        // `--mute` is only for this once.
        let (volume, mute) = (self.sound.volume, self.sound.mute && !self.options.mute);
        if let Err(e) = Settings::change(&self.home, |s| (s.volume, s.mute) = (volume, mute)) {
            self.say(format!("The volume could not be kept. {e}"), true);
        }
    }

    /// Turn the console off, and close its window.
    fn leave(&mut self, ctx: &egui::Context) {
        self.console.stop();
        self.closing = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// One quick save for each disc, each system update, each region and each of the
    /// user's own consoles, since a state only fits those it was made with.
    fn quick(&self) -> PathBuf {
        let disc = self.tray.as_deref().and_then(|p| self.shelf.entry(p)).and_then(|e| e.disc);
        let update = self.update();
        let update = update.as_deref().map(|u| (u, self.region()));
        let stored = self.options.nand.is_none().then(|| consoles::current(&self.home, &self.settings)).filter(|c| *c != consoles::HOME);
        self.home.join("states").join(state_name(self.disc_name().as_deref(), disc, update, stored))
    }

    fn disc_name(&self) -> Option<String> {
        let p = self.tray.as_deref()?;
        let title = self.shelf.entry(p).map(|e| e.title.clone());
        Some(title.unwrap_or_else(|| p.file_stem().unwrap_or_default().to_string_lossy().into_owned()))
    }

    fn act(&mut self, ctx: &egui::Context, frame: &eframe::Frame, act: Act) {
        match act {
            Act::AskStop => self.question = Some(Question::Stop),
            Act::AskRestart => self.question = Some(Question::Restart),
            Act::AskRestartByEject => self.question = Some(Question::RestartByEject),
            Act::Start => self.start(ctx, None),
            Act::TogglePause => {
                self.console.send(if self.console.snap.state == RunState::Paused { Cmd::Run } else { Cmd::Pause });
            }
            Act::PickDisc => {
                self.picking_disc = Some(job::pick_file(ctx, frame, "Disc image", ("Disc images", &["iso"])));
            }
            Act::Insert(p) => match Disc::open(&p) {
                Ok(disc) => {
                    self.shelf.add(&self.home, &self.settings.folders, &p);
                    self.console.send(Cmd::Disc(Some(Box::new(disc))));
                    self.menu = false;
                    self.tray = Some(p);
                }
                Err(e) => self.say(format!("{}: {e}", p.display()), true),
            },
            Act::TakeOut => {
                self.tray = None;
                self.console.send(Cmd::Disc(None));
            }
            Act::Eject => self.console.send(Cmd::Eject),
            Act::LookForDrives => self.spare = drives::spare_usb(&self.home),
            Act::PickDrive => {
                self.picking_drive = Some(job::pick_file(ctx, frame, "USB drive", ("Drives of xbox-eos", &["img"])));
            }
            Act::Connect(drive) => self.changes.push_back(Change { drive, plug: true, ordered: false, waits: None }),
            Act::Disconnect(drive) => self.changes.push_back(Change { drive, plug: false, ordered: false, waits: None }),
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
                    self.start(ctx, Some(from));
                } else {
                    self.console.send(Cmd::Load(from));
                }
            }
            Act::Cover => self.take_cover(ctx),
            Act::Fullscreen => self.set_fullscreen(ctx, !self.fullscreen),
            Act::Stats => self.options.stats = self.options.stats.next(),
            Act::Record => self.record(ctx),
            Act::Developer => self.developer ^= true,
            Act::Keep => self.keep_settings(),
        }
    }

    fn record(&mut self, ctx: &egui::Context) {
        if self.recording.is_some() {
            return;
        }
        let taken = Recording::take();
        let (folder, name) = (self.home.join("recordings"), file_name(self.disc_name().as_deref()));
        self.recording = Some(Job::new(ctx, move || {
            let timeline = Timeline::new(taken);
            let saved = timeline::save(&timeline, &folder, &name);
            (timeline, saved)
        }));
    }

    fn recorded(&mut self) {
        let Some((timeline, saved)) = job::take(&mut self.recording) else { return };
        self.timeline = Some(timeline);
        self.page = Page::Timeline;
        match saved {
            Ok(p) => self.say(format!("Recorded the last 10 seconds. F12 shows them. They are also in {}", p.display()), false),
            Err(e) => self.say(format!("The recording could not be kept, but F12 shows it. {e}"), true),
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
            let learned = self.shelf.learn(&self.home, id, name, &picture);
            if let Err(e) = learned {
                self.say(format!("The game's name could not be kept. {e}"), true);
            }
        }
        let nameless = self.tray.as_deref().and_then(|p| self.shelf.nameless(p));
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
        let Some(e) = self.tray.as_deref().and_then(|p| self.shelf.entry(p)).cloned() else {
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
        if pressed(Key::Escape) {
            self.menu ^= true;
            self.moved = Instant::now() - Duration::from_secs(60);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, Key::F3)) {
            self.act(ctx, frame, Act::Record);
        }
        // `xe_boot::controls` leaves these to the window.
        for (key, act) in [
            (Key::F3, Act::Stats),
            (Key::F5, Act::Save),
            (Key::F8, Act::TogglePause),
            (Key::F9, Act::Load),
            (Key::F11, Act::Fullscreen),
            (Key::F12, Act::Developer),
        ] {
            if pressed(key) {
                self.act(ctx, frame, act);
            }
        }
    }

    fn dropped(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let paths: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if paths.is_empty() {
            return;
        }
        let find = |ending: &str| paths.iter().find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case(ending))).cloned();
        match (find("iso"), find("img")) {
            (Some(disc), _) => self.act(ctx, frame, Act::Insert(disc)),
            (_, Some(drive)) => self.act(ctx, frame, Act::Connect(drive)),
            _ => self.say("Only a disc image (.iso) or a USB drive (.img) can go in here.", false),
        }
    }

    /// Hand the controls to the console, but only while its picture has the
    /// user's attention.
    fn drive_controller(&mut self, ctx: &egui::Context) {
        let mut read = self.input.read(ctx);
        let attends = self.question.is_none() && !self.menu;
        let clear = attends && self.console.running() && !egui::Popup::is_any_open(ctx);
        let page = self.page_shown.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if self.mouse.read(ctx, &page, self.console.shown_at.filter(|_| clear), &mut read) {
            self.moved = Instant::now() - Duration::from_secs(60);
            self.say("Esc gives the mouse back.", false);
        }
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

    /// `covered` is how much of the top the bar lies over.
    fn watch_page(&mut self, ui: &mut Ui, frame: &eframe::Frame, covered: f32) {
        let rect = ui.max_rect();
        ui.painter().rect_filled(rect, 0.0, Color32::BLACK);
        // A picture for the library is of the game alone.
        let paused = self.console.snap.state == RunState::Paused && self.console.cover.is_none();
        let dim = if paused { 0.55 } else { 1.0 };
        if self.console.trouble().is_some() {
            self.console.paint(ui, rect, 0.2);
            self.trouble(ui, frame);
            return;
        }
        self.console.shown_at = self.console.paint(ui, rect, dim);
        if self.console.cover.is_none()
            && let Some(m) = self.console.meter()
        {
            self.overlay.show(ui.painter(), rect.with_min_y(rect.top() + covered), self.options.stats, &m);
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
    fn starting(&self, ui: &Ui, rect: Rect) {
        const ART: f32 = 72.0;
        const TRACK: f32 = 240.0;
        let ctx = ui.ctx();
        let p = ui.painter();
        p.rect_filled(rect, 0.0, GROUND);
        let (x, y) = (rect.center().x, rect.center().y - 60.0);
        let art = Rect::from_center_size(pos2(x, y - ART * 0.5), vec2(ART, ART));
        match &self.art {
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
        // Without `play` the console does not start a disc by itself.
        if game.is_some() && !self.options.play {
            let keys = CONTROLS[0].keys(&self.settings).into_iter().map(key_label).collect::<Vec<_>>().join(" or ");
            let keys = if keys.is_empty() { String::new() } else { format!(" ({keys})") };
            centred(y + 112.0, &format!("When the dashboard is there, press A{keys} to play"), egui::FontId::proportional(13.0), INK);
        }
    }

    fn trouble(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        let Some(why) = self.console.trouble().map(str::to_string) else { return };
        let boot = self.boot();
        let no_files = !boot.complete();
        let no_drive = boot.hdd.iter().chain(&boot.usb).any(|p| !p.exists());
        let no_disc = boot.disc.is_some_and(|p| !p.exists());
        let no_card = self.card.is_err() && !self.options.software;
        let gone = [(no_card, Gone::Card), (no_files, Gone::Files), (no_drive, Gone::Drive), (no_disc, Gone::Disc)];
        let gone = gone.into_iter().find(|g| g.0).map(|g| g.1);
        let (title, text) = explain(&why, self.console.never_started(), gone);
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
                        if !no_card && ui.add(theme::primary("Start again")).clicked() {
                            acts.push(Act::Start);
                        }
                        if !no_card && self.quick().exists() && ui.button("Load the quick save").clicked() {
                            acts.push(Act::Load);
                        }
                        if ui.button("Turn it off").clicked() {
                            self.leave(&ctx);
                        }
                    });
                });
            });
        });
        for a in acts {
            self.act(&ctx, frame, a);
        }
    }

    fn ask(&mut self, ctx: &egui::Context) {
        let Some(q) = self.question else { return };
        let (title, yes) = match q {
            Question::Stop => ("Turn the console off?", "Turn it off"),
            Question::Restart => ("Restart the console?", "Restart it"),
            Question::RestartByEject => ("Restart the console with the eject button?", "Restart it"),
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
            Question::Stop => self.leave(ctx),
            Question::Restart => self.restart(ctx, None),
            Question::RestartByEject => self.restart(ctx, Some(EJECT_BUTTON)),
        }
    }

    fn toast(&mut self, ctx: &egui::Context) {
        let Some(t) = &self.toast else { return };
        let Some(left) = t.stay().checked_sub(t.since.elapsed()) else {
            self.toast = None;
            return;
        };
        ctx.request_repaint_after(left);
        let at = egui::Area::new(egui::Id::unique("toast")).anchor(Align2::RIGHT_BOTTOM, vec2(-16.0, -16.0));
        let r = at.order(egui::Order::Tooltip).show(ctx, |ui| {
            let edge = egui::Stroke::new(1.0, if t.bad { BAD } else { LINE });
            egui::Frame::new()
                .fill(theme::RAISED)
                .stroke(edge)
                .corner_radius(theme::CORNER)
                .inner_margin(egui::Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_max_width(560.0_f32.min(ctx.content_rect().width() - 80.0));
                    ui.label(&t.text);
                    if let Some(news) = &t.news {
                        ui.add_space(8.0);
                        ui.label(news);
                    }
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

enum Gone {
    Card,
    Drive,
    Disc,
    Files,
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

fn file_name(game: Option<&str>) -> String {
    game.unwrap_or("console").chars().map(|c| if c.is_alphanumeric() { c } else { '-' }).collect()
}

/// What the quick save of a game is called. `disc` is which of its discs it is
/// made with, and how many there are. `update` is what the console started from,
/// if not from a NAND dump, and its region. `stored` is which of the user's own it is,
/// if not the first.
fn state_name(game: Option<&str>, disc: Option<[u8; 2]>, update: Option<(&Path, Region)>, stored: Option<&str>) -> String {
    let name = file_name(game);
    let disc = disc.map_or(String::new(), |[n, _]| format!("-disc-{n}"));
    let update = update.and_then(|(u, region)| {
        let region = if region == Region::default() { String::new() } else { format!("-{region:?}") };
        Some(format!("-update-{}{region}", file_name(u.file_stem()?.to_str())))
    });
    let from = update.or_else(|| Some(format!("-{}", stored?)));
    format!("{name}{disc}{}.state", from.unwrap_or_default())
}

/// Why a quick save or a disc was turned down.
fn plain(why: &str) -> String {
    let text = if why.contains("written to since") {
        "This quick save does not fit any more. The console has written to its drives since, and going back would damage what is on them."
    } else if ["made with another", "drive, and there is none now", "cannot resume with one"].iter().any(|s| why.contains(s)) {
        if why.contains("hard drive") {
            "This quick save was made with another hard drive, or with none. To change the hard drive, turn the console off. The save fits only as long as the console has not written to its drives since."
        } else {
            // A console that runs writes to a USB drive as soon as it is there.
            "This quick save was made with other USB drives connected to the console. To go back to it, pause, connect the same ones and load it again."
        }
    } else {
        return why.into();
    };
    text.into()
}

/// The emulator's reason in words for someone who wants to play. `gone` is
/// what the console was given and is not there.
fn explain(why: &str, never_started: bool, gone: Option<Gone>) -> (&'static str, String) {
    let has = |s: &str| why.contains(s);
    if never_started {
        let text = if has("in use by another emulator") {
            "One of its drives is in use by another window of xbox-eos. Turn that console off first, or connect another drive."
        } else if has("onebl_key") || has("CB is not decrypted") {
            "The 1BL key is missing or wrong, so the first bootloader stays closed."
        } else if let Some(gone) = gone {
            match gone {
                Gone::Card => {
                    "xbox-eos found no graphics card that can draw for the console. If this PC has one with Vulkan or Direct3D 12, install its current driver and try again."
                }
                Gone::Drive => {
                    "One of its drives is not where it was. Connect another one on the launcher's page \"Drives\", or disconnect it."
                }
                Gone::Disc => "The disc image is not where it was.",
                Gone::Files => "One of its files is not where it was. The launcher's page \"Console setup\" says which.",
            }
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
    // `ui` is not called while the window is minimized.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.screenshot(ctx);
        self.console.update(ctx, frame, &self.sound.queue);
        match self.console.snap.power {
            Some(Power::Off) if !self.closing => self.leave(ctx),
            Some(Power::Restart(cause)) => self.restart(ctx, Some(cause)),
            _ => {}
        }
        self.obey(ctx);
        self.change_drives(ctx);
        self.sound.update();
        let asked = self.options.bench.is_some() || self.options.record.is_some();
        let watched = asked || self.options.stats != crate::perf::Panel::Off;
        if let Ok(c) = &self.card {
            c.timings.measure.store(watched, std::sync::atomic::Ordering::Relaxed);
        }
        if watched && self.measured.elapsed() > Duration::from_millis(500) {
            self.measured = Instant::now();
            let memory = Memory::now(self.card.as_ref().ok());
            if let Some(mut m) = self.console.meter() {
                m.memory = memory;
            }
        }
        if self.options.record.is_some_and(|after| self.t0.elapsed().as_secs_f32() >= after) {
            self.options.record = None;
            self.record(ctx);
        }
        if let (Some(b), Some(mut m)) = (&mut self.options.bench, self.console.meter()) {
            b.update(ctx, self.t0, &mut m);
        }
        if ctx.input(|i| i.viewport().close_requested()) && self.console.can_lose() && !self.closing && !self.unattended() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            self.question = Some(Question::Stop);
        }
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.learn_name();
        self.recorded();
        self.dropped(&ctx, frame);
        self.hotkeys(&ctx, frame);
        self.drive_controller(&ctx);
        if let Some(p) = job::take(&mut self.picking_disc).flatten() {
            self.act(&ctx, frame, Act::Insert(p));
        }
        if let Some(p) = job::take(&mut self.picking_drive).flatten() {
            self.act(&ctx, frame, Act::Connect(p));
        }
        if let Some(saved) = self.console.cover.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.console.cover = None;
            match saved {
                Ok(()) => self.say("The library shows this picture now.", false),
                Err(e) => self.say(format!("The picture could not be kept: {e}."), true),
            }
        }
        self.hear();
        if !self.mouse.works(&ctx) && ctx.input(|i| i.pointer.delta() != vec2(0.0, 0.0) || i.pointer.any_down()) {
            self.moved = Instant::now();
        }

        if !self.console.on() {
            return;
        }
        let called = self.disc_name();
        if called != self.called {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(called.clone().unwrap_or_else(|| "xbox-eos".into())));
            self.called = called;
        }
        let acts = if self.developer {
            let acts = egui::Panel::top("bar").exact_size(bar::HEIGHT).frame(egui::Frame::new()).show(ui, |ui| self.bar(ui)).inner;
            self.developer_view(ui, frame);
            acts
        } else {
            self.picture_and_bar(ui, frame)
        };
        for a in acts {
            self.act(&ctx, frame, a);
        }
        self.ask(&ctx);
        if self.console.cover.is_none() {
            self.toast(&ctx);
        }
    }

    fn on_exit(&mut self) {
        self.console.stop();
        self.console.wait();
        if let Some(job) = self.recording.take() {
            job.wait();
        }
    }
}

impl App {
    /// The bar lies over the top of the picture, while it is wanted.
    fn picture_and_bar(&mut self, ui: &mut Ui, frame: &eframe::Frame) -> Vec<Act> {
        const LINGER: Duration = Duration::from_millis(2500);
        let ctx = ui.ctx().clone();
        let rect = ui.max_rect();
        let awake = self.moved.elapsed() < LINGER;
        if awake {
            ctx.request_repaint_after(LINGER - self.moved.elapsed());
        }
        let held = self.console.cover.is_some();
        let show = !held && (awake || self.menu || !self.console.running() || egui::Popup::is_any_open(&ctx));
        // A picture for the library is of the game alone, at once.
        let t = ctx.animate_bool_with_time(egui::Id::unique("bar"), show, if held { 0.0 } else { 0.12 });
        let covered = bar::HEIGHT * t;
        egui::CentralPanel::default().frame(egui::Frame::new()).show(ui, |ui| self.watch_page(ui, frame, covered));
        if t == 0.0 {
            if !self.mouse.points() {
                ctx.set_cursor_icon(egui::CursorIcon::None);
            }
            return Vec::new();
        }
        let at = Rect::from_min_size(pos2(rect.left(), rect.top() + covered - bar::HEIGHT), vec2(rect.width(), bar::HEIGHT));
        let area = egui::Area::new(egui::Id::unique("bar over the picture")).fixed_pos(at.min).constrain(false);
        let shown = area.show(&ctx, |ui| {
            ui.set_min_size(at.size());
            ui.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| self.bar(ui)).inner
        });
        shown.inner
    }

    fn bar(&mut self, ui: &mut Ui) -> Vec<Act> {
        let (disc, gamepad) = (self.disc_name(), self.input.gamepad());
        let hard = self.drive().map(|d| drives::name(&d));
        let facts = bar::Facts {
            console: &self.console,
            disc: disc.as_deref(),
            hard: hard.as_deref(),
            usb: &self.usb,
            left_out: &self.left_out,
            spare: &self.spare,
            gamepad: gamepad.as_deref(),
            fullscreen: self.fullscreen,
            from_nand: self.update().is_none(),
        };
        bar::show(ui, &facts, &mut self.sound)
    }

    fn developer_view(&mut self, ui: &mut Ui, frame: &eframe::Frame) {
        // Only one of the pages has the picture.
        self.console.shown_at = None;
        let side = egui::Frame::new().fill(GROUND).inner_margin(12);
        let time = self.t0.elapsed().as_secs_f32();
        egui::Panel::top("machine").frame(egui::Frame::new().fill(GROUND).inner_margin(12)).show(ui, |ui| {
            ui.horizontal(|ui| {
                for (page, name) in [(Page::Picture, "Picture"), (Page::Processor, "Processor"), (Page::Timeline, "Timeline")] {
                    ui.selectable_value(&mut self.page, page, name);
                }
            });
            if self.page != Page::Timeline {
                machine::top(ui, &self.console.snap, time, |c| self.console.send(c));
            }
        });
        if self.page == Page::Timeline {
            egui::CentralPanel::default().frame(side).show(ui, |ui| match &mut self.timeline {
                Some(t) => t.show(ui),
                None => {
                    ui.label("Press Shift+F3 right after a hitch to see here what every part did in the last 10 seconds.");
                    if ui.button("Record the last 10 seconds").clicked() {
                        self.record(ui.ctx());
                    }
                }
            });
            return;
        }
        egui::Panel::left("signals").default_size(270.0).frame(side).show(ui, |ui| machine::left(ui, &self.console.snap));
        egui::Panel::right("devices").default_size(340.0).frame(side).show(ui, |ui| machine::right(ui, &self.console.snap));
        egui::CentralPanel::default().frame(egui::Frame::new().fill(GROUND)).show(ui, |ui| {
            if self.page == Page::Processor {
                machine::center(ui, &self.console.snap);
            } else {
                self.watch_page(ui, frame, 0.0);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_benchmark_ends_while_the_window_is_hidden() {
        let home = std::env::temp_dir().join(format!("xe-view-bench-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let out = home.join("report.txt").to_string_lossy().into_owned();
        let bench = Some(crate::bench::Bench::new(0.0, 0.0, out.clone()));
        let ctx = egui::Context::default();
        let options = Options { home: home.clone(), mute: true, bench, ..Default::default() };
        let mut app = App::new(&eframe::CreationContext::_new_kittest(ctx.clone()), options, Err(String::new()), Arc::default());
        // eframe calls nothing but this for a window that is minimized.
        let mut tick = || ctx.run_logic(&Default::default(), |ctx| eframe::App::logic(&mut app, ctx, &mut eframe::Frame::_new_kittest()));
        tick();
        let sent = tick().viewport_commands;
        let written = std::fs::read(&out).is_ok();
        eframe::App::on_exit(&mut app);
        std::fs::remove_dir_all(&home).unwrap();
        assert!(written);
        assert!(sent.values().flatten().any(|c| *c == egui::ViewportCommand::Close));
    }

    #[test]
    fn a_recording_is_kept_when_a_minimized_window_closes_right_after() {
        let (mut app, home) = app("record");
        app.options.record = Some(0.0);
        let ctx = egui::Context::default();
        let _ = ctx.run_logic(&Default::default(), |ctx| eframe::App::logic(&mut app, ctx, &mut eframe::Frame::_new_kittest()));
        eframe::App::on_exit(&mut app);
        let kept = std::fs::read_dir(home.join("recordings")).map_or(0, |d| d.count());
        std::fs::remove_dir_all(&home).unwrap();
        assert_eq!(kept, 2, "the recording and its summary");
    }

    #[test]
    fn shift_may_be_let_go_in_the_same_frame() {
        let (mut app, home) = app("shift");
        let modifiers = egui::Modifiers::SHIFT;
        let events = vec![egui::Event::Key { key: Key::F3, physical_key: None, pressed: true, repeat: false, modifiers }];
        let raw = egui::RawInput { events, ..Default::default() };
        let _ = egui::Context::default().run_ui(raw, |ui| app.hotkeys(ui.ctx(), &eframe::Frame::_new_kittest()));
        assert!(app.recording.is_some());
        assert!(app.options.stats == crate::perf::Panel::Off);
        eframe::App::on_exit(&mut app);
        std::fs::remove_dir_all(&home).unwrap();
    }

    fn app(name: &str) -> (App, PathBuf) {
        let home = std::env::temp_dir().join(format!("xe-view-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let options = Options { home: home.clone(), mute: true, ..Default::default() };
        let cc = eframe::CreationContext::_new_kittest(egui::Context::default());
        (App::new(&cc, options, Err(String::new()), Arc::default()), home)
    }

    #[test]
    fn the_console_starts_from_the_update_the_launcher_has_set() {
        let (mut app, home) = app("update");
        app.settings.usb = vec!["stick.img".into()];
        app.settings.update = Some(17559);
        app.plug_drives();
        assert_eq!(app.boot().update, Some(xe_boot::updates::file(&home, 17559)));
        assert_eq!(app.boot().usb, [home.join("stick.img")]);
        app.act(&egui::Context::default(), &eframe::Frame::_new_kittest(), Act::Save);
        assert!(app.toast.is_none() && home.join("states").exists());
        let quick = app.quick();
        app.settings.region = Region::Europe;
        assert_eq!(app.boot().region, Region::Europe);
        assert_ne!(app.quick(), quick);
        app.options.region = Some(Region::Free);
        assert_eq!((app.boot().region, app.quick()), (Region::Free, quick.clone()));

        app.options.nand = Some("other.bin".into());
        assert_ne!(app.quick(), quick, "one does not take the place of the other");
        assert_eq!((app.boot().update, app.boot().nand), (None, "other.bin".into()));
        app.plug_drives();
        assert_eq!(app.boot().usb, [home.join("stick.img")]);
        eframe::App::on_exit(&mut app);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_region_chosen_while_the_console_is_on_counts_from_the_restart() {
        let (mut app, home) = app("region");
        app.settings.update = Some(17559);
        let quick = app.quick();
        // The launcher does this.
        Settings::change(&home, |s| s.region = Region::Japan).unwrap();
        assert_eq!(app.quick(), quick, "the console that is on is still for the old one");
        app.restart(&egui::Context::default(), None);
        assert_eq!(app.boot().region, Region::Japan);
        assert_ne!(app.quick(), quick);
        eframe::App::on_exit(&mut app);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn saving_twice_is_confirmed_twice() {
        let (mut app, home) = app("told");
        for _ in 0..2 {
            app.console.snap.message = "saved quick.state".into();
            app.hear();
            assert!(app.toast.take().is_some_and(|t| !t.bad));
            app.hear();
            assert!(app.toast.is_none(), "once each");
        }
        eframe::App::on_exit(&mut app);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn two_warnings_at_a_start_can_both_be_read() {
        let (mut app, home) = app("warnings");
        app.say("The USB drive is left out.", true);
        app.warnings.0.send("Profiles are corrupted.".into()).unwrap();
        app.console.snap.message = "quick.state: the drive was written to since".into();
        app.hear();
        let text = app.toast.as_ref().unwrap().text.clone();
        assert!(["USB drive", "Profiles", "quick save"].iter().all(|w| text.contains(w)), "{text}");
        app.say("The USB drive is left out.", true);
        assert_eq!(app.toast.as_ref().unwrap().text, text, "once each");
        eframe::App::on_exit(&mut app);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_warning_stays_when_there_is_good_news_or_a_restart() {
        let (mut app, home) = app("stays");
        let warned = |app: &App| app.toast.as_ref().is_some_and(|t| t.bad && t.text == "Profiles are corrupted.");
        app.say("Profiles are corrupted.", true);
        app.console.snap.message = "saved quick.state".into();
        app.hear();
        assert!(warned(&app) && app.toast.as_ref().unwrap().news.is_some());
        app.restart(&egui::Context::default(), None);
        assert!(warned(&app) && app.toast.as_ref().unwrap().news.is_none());

        app.toast = None;
        let before = app.warnings.0.clone();
        app.restart(&egui::Context::default(), None);
        before.send("Profiles are corrupted.".into()).unwrap();
        app.hear();
        assert!(warned(&app), "from the console that was still starting at the restart");
        eframe::App::on_exit(&mut app);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn the_dashboard_is_known_without_a_look_into_the_update() {
        let (mut app, home) = app("dashboard");
        app.settings.update = Some(17559);
        assert_eq!(app.dashboard(), Some(17559));
        app.options.update = Some("other.zip".into());
        assert_eq!(app.dashboard(), None, "the command line's is another");
        app.options = Options { nand: Some("other.bin".into()), ..Default::default() };
        assert_eq!(app.dashboard(), None);
        eframe::App::on_exit(&mut app);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_disc_that_cannot_be_read_does_not_take_the_place_of_the_one_in_the_drive() {
        let (mut app, home) = app("insert");
        let (good, bad) = (home.join("good.iso"), home.join("bad.iso"));
        std::fs::write(&good, [0; 2048]).unwrap();
        std::fs::write(&bad, [0; 100]).unwrap();
        let (ctx, frame) = (egui::Context::default(), eframe::Frame::_new_kittest());
        app.act(&ctx, &frame, Act::Insert(good.clone()));
        app.act(&ctx, &frame, Act::Insert(bad));
        assert_eq!(app.tray, Some(good));
        assert!(app.toast.as_ref().is_some_and(|t| t.bad));
        eframe::App::on_exit(&mut app);
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// Do one thing with the drives, and tell what the user is told.
    fn change(app: &mut App, act: Act) -> (String, bool) {
        app.act(&egui::Context::default(), &eframe::Frame::_new_kittest(), act);
        settle(app);
        app.toast.take().map(|t| (t.text, t.bad)).unwrap()
    }

    fn settle(app: &mut App) {
        let ctx = egui::Context::default();
        while !app.changes.is_empty() || app.changing.is_some() {
            let _ = ctx.run_logic(&Default::default(), |ctx| eframe::App::logic(app, ctx, &mut eframe::Frame::_new_kittest()));
        }
    }

    #[test]
    fn usb_drives_come_and_go_and_the_settings_follow() {
        let (mut app, home) = app("drives");
        let folder = drives::usual_folder(&home);
        let hard = drives::make(&folder, "Hard", 8, false).unwrap();
        let stick = drives::make(&folder, "Stick", 8, true).unwrap();
        app.settings = drives::connect(&home, &hard).unwrap();
        let kept = || Settings::load(&home).0.usb(&home);

        app.act(&egui::Context::default(), &eframe::Frame::_new_kittest(), Act::LookForDrives);
        assert_eq!(app.spare, std::slice::from_ref(&stick));
        assert_eq!(change(&mut app, Act::Connect(stick.clone())), ("Stick is connected.".into(), false));
        assert_eq!((&app.usb, kept(), app.boot().usb), (&vec![stick.clone()], vec![stick.clone()], vec![stick.clone()]));
        assert!(change(&mut app, Act::Connect(stick.clone())).1, "it is in already");
        assert_eq!(app.usb.len(), 1);

        assert_eq!(change(&mut app, Act::Disconnect(stick.clone())), ("Stick is disconnected.".into(), false));
        assert!(app.usb.is_empty() && kept().is_empty() && app.boot().usb.is_empty());
        for act in [Act::Connect(hard.clone()), Act::Disconnect(hard.clone())] {
            assert_eq!(change(&mut app, act), ("Hard is the hard drive. Turn the console off to change that.".into(), true));
        }
        assert_eq!(app.drive(), Some(hard));
        assert_eq!(change(&mut app, Act::Disconnect(stick)), ("Stick is not connected.".into(), true));
        eframe::App::on_exit(&mut app);
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// The launcher looks into free drives whenever one was changed.
    #[test]
    fn a_drive_that_is_in_use_for_a_moment_is_waited_for() {
        let (mut app, home) = app("busy");
        let stick = drives::make(&drives::usual_folder(&home), "Stick", 8, true).unwrap();
        let ctx = egui::Context::default();
        let user = DiskImage::open(&stick, true).unwrap();
        app.act(&ctx, &eframe::Frame::_new_kittest(), Act::Connect(stick.clone()));
        for _ in 0..10 {
            let _ = ctx.run_logic(&Default::default(), |ctx| eframe::App::logic(&mut app, ctx, &mut eframe::Frame::_new_kittest()));
        }
        assert!(app.toast.is_none() && app.usb.is_empty());
        app.changes[0].waits = Instant::now().checked_sub(PATIENCE);
        settle(&mut app);
        assert_eq!(app.toast.take().unwrap().text, "Stick is in use by another window of xbox-eos.");

        app.act(&ctx, &eframe::Frame::_new_kittest(), Act::Connect(stick.clone()));
        let _ = ctx.run_logic(&Default::default(), |ctx| eframe::App::logic(&mut app, ctx, &mut eframe::Frame::_new_kittest()));
        drop(user);
        settle(&mut app);
        assert_eq!(app.usb, [stick]);
        eframe::App::on_exit(&mut app);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_drive_that_the_dashboard_cannot_read_can_be_disconnected() {
        let (mut app, home) = app("left-out");
        let stick = drives::make(&drives::usual_folder(&home), "Stick", 8, true).unwrap();
        app.settings = drives::connect(&home, &stick).unwrap();
        app.left_out = vec![stick.clone()];
        assert_eq!(change(&mut app, Act::Disconnect(stick)), ("Stick is disconnected.".into(), false));
        assert!(app.left_out.is_empty() && Settings::load(&home).0.usb.is_empty());
        eframe::App::on_exit(&mut app);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_quick_save_with_other_drives_tells_what_can_be_done() {
        for (why, does) in [
            ("save state: made with a USB drive, and there is none now", "pause"),
            ("save state: made with another USB drive", "pause"),
            ("save state: made with another hard drive", "turn the console off"),
            ("save state: made with a hard drive, and there is none now", "turn the console off"),
            ("save state: made without a hard drive, so it cannot resume with one", "turn the console off"),
        ] {
            assert!(plain(why).contains(does), "{why}: {}", plain(why));
        }
    }

    #[test]
    fn drives_named_on_the_command_line_leave_the_settings_alone() {
        let home = std::env::temp_dir().join(format!("xe-view-named-{}", std::process::id()));
        let [a, b] = ["A", "B"].map(|n| drives::make(&home, n, 8, true).unwrap());
        let options = Options { home: home.clone(), mute: true, usb: vec![a.clone()], ..Default::default() };
        let cc = eframe::CreationContext::_new_kittest(egui::Context::default());
        let mut app = App::new(&cc, options, Err(String::new()), Arc::default());
        app.plug_drives();
        change(&mut app, Act::Connect(b.clone()));
        change(&mut app, Act::Disconnect(a));
        app.plug_drives();
        assert_eq!(app.usb, [b], "also at the next start");
        assert!(Settings::load(&home).0.usb.is_empty());
        eframe::App::on_exit(&mut app);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn each_disc_of_a_game_has_a_quick_save_of_its_own() {
        assert_eq!(state_name(None, None, None, None), "console.state");
        assert_eq!(state_name(Some("Harbour: Lights"), None, None, None), "Harbour--Lights.state");
        assert_ne!(state_name(Some("Far"), Some([1, 2]), None, None), state_name(Some("Far"), Some([2, 2]), None, None));
        assert_eq!(state_name(None, None, None, Some("00ff")), "console-00ff.state");
        let update = |region| state_name(None, None, Some(("updates/17559.zip".as_ref(), region)), Some("00ff"));
        assert_eq!(update(Region::Free), "console-update-17559.state");
        assert_eq!(update(Region::Japan), "console-update-17559-Japan.state");
    }
}
