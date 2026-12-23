//! xe-view: watch the emulated console boot from the user's own NAND.
//!
//! Usage: xe-view [--nand FILE] [--keys FILE] [--fuses FILE] [--paused] [--mute] [--lax]
//!                [--hdd FILE [--hdd-scratch]] [--disc FILE.iso]
//!                [--renderer gpu|software] [--one-thread]
//!                [--load FILE.state] [--snap FILE.png --after SECONDS]
//!                [--bench SECONDS [--warm SECONDS] [--out FILE] [--pad AT:NAME=TO,...]]
//!
//! `--hdd` attaches a hard drive made by `xeos disk create`; with
//! `--hdd-scratch` nothing is written to its file. A state made with a hard
//! drive only loads while the drive's contents are the same.
//!
//! The console's CPU threads run side by side on several of the host's.
//! `--one-thread` gives that up for runs that repeat exactly.
//!
//! `--load` resumes a state saved here or with `xeos boot --save`.
//! `--snap` saves a screenshot of the window after the given time and exits.
//!
//! F3 shows frame times, small, in full or not at all, and so does
//! `--stats small|full`. `--bench` measures them
//! for a while and exits, leaving a report at FILE and every frame in FILE.csv.
//! `--pad` moves controls at seconds of the console's time.
//!
//! Space runs/pauses, Tab switches between the screen and the machine's
//! insides, F shows nothing but the screen, F5 saves and F9 loads. S steps
//! one instruction, N steps 1000, R resets.
//!
//! A gamepad on this computer works as the console's controller. So do the
//! keys listed under the picture; P pulls the controller out or plugs it in.
//! M mutes the sound, - and = change its volume.
//!
//! E presses the console's eject button. Drop an .iso on the window to put
//! that disc in the drive.

mod input;
mod perf;
mod sound;
mod worker;

use eframe::egui::{self, Color32, FontId, RichText, Sense, Stroke, vec2};
use worker::{Cmd, RunState, Snapshot, Worker};
use xe_gpu::host;
use xe_machine::Stage;

// Palette: graphite panels, amber for "reached", teal for "live now".
const BG: Color32 = Color32::from_rgb(0x12, 0x13, 0x15);
const PANEL: Color32 = Color32::from_rgb(0x19, 0x1b, 0x1e);
const CARD: Color32 = Color32::from_rgb(0x21, 0x24, 0x28);
const LINE: Color32 = Color32::from_rgb(0x2e, 0x32, 0x37);
const TEXT: Color32 = Color32::from_rgb(0xd6, 0xd3, 0xcc);
const DIM: Color32 = Color32::from_rgb(0x82, 0x80, 0x7a);
const AMBER: Color32 = Color32::from_rgb(0xe8, 0xa3, 0x3d);
const TEAL: Color32 = Color32::from_rgb(0x4f, 0xc3, 0xb5);
const RED: Color32 = Color32::from_rgb(0xe0, 0x5d, 0x4f);
const BLUE: Color32 = Color32::from_rgb(0x7a, 0xa2, 0xe3);

/// The boot path in order, as drawn on the journey track.
const JOURNEY: [(Option<Stage>, &str, &str); 8] = [
    (None, "1BL", "boot ROM (stand-in)"),
    (Some(Stage::CbA), "CB_A", "2nd stage loader"),
    (Some(Stage::CbBSram), "CB_B", "3rd stage loader"),
    (Some(Stage::CbBCacheRam), "HW init", "CB_B trains the hardware"),
    (Some(Stage::Cd), "CD", "4th stage: kernel loader"),
    (Some(Stage::Hypervisor), "Hypervisor", "privileged core"),
    (Some(Stage::Kernel), "Kernel", "OS kernel"),
    (Some(Stage::Title), "Programs", "animation, dashboard"),
];

fn main() -> eframe::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cfg = xe_boot::BootConfig { cache: Some("user/cache".into()), ..Default::default() };
    let mut autorun = true;
    let mut mute = false;
    let mut snap: Option<(String, f32)> = None;
    let mut after = 20.0f32;
    let mut nand_given = false;
    let mut resume = None;
    let mut software = false;
    let mut parallel = true;
    let mut bench = None;
    let (mut warm, mut out) = (0.0, String::from("user/out/bench.txt"));
    let mut script = Vec::new();
    let mut panel = perf::Panel::Off;
    let mut i = 0;
    while i < args.len() {
        let val = |i: usize| args.get(i + 1).cloned().unwrap_or_default();
        match args[i].as_str() {
            "--bench" => {
                bench = val(i).parse::<f32>().ok();
                i += 1;
            }
            "--stats" => {
                panel = match val(i).as_str() {
                    "small" => perf::Panel::Small,
                    _ => perf::Panel::Full,
                };
                i += 1;
            }
            "--warm" => {
                warm = val(i).parse().unwrap_or(0.0);
                i += 1;
            }
            "--out" => {
                out = val(i);
                i += 1;
            }
            "--pad" => {
                let event = |e: &str| {
                    let (at, what) = e.split_once(':')?;
                    let (name, to) = what.split_once('=').unwrap_or((what, "1"));
                    Some((at.parse().ok()?, name.to_string(), to.parse().ok()?))
                };
                let events: Option<Vec<_>> = val(i).split(',').map(event).collect();
                script = events.unwrap_or_else(|| {
                    eprintln!("--pad wants SECONDS:NAME=TO,...");
                    std::process::exit(2);
                });
                i += 1;
            }
            "--nand" => {
                cfg.nand = val(i).into();
                nand_given = true;
                i += 1;
            }
            "--snap" => {
                snap = Some((val(i), 0.0));
                i += 1;
            }
            "--after" => {
                after = val(i).parse().unwrap_or(20.0);
                i += 1;
            }
            "--load" => {
                resume = Some(val(i).into());
                i += 1;
            }
            "--hdd" => {
                cfg.hdd = Some(val(i).into());
                i += 1;
            }
            "--cache" => {
                cfg.cache = Some(val(i).into());
                i += 1;
            }
            "--hdd-scratch" => cfg.hdd_scratch = true,
            "--disc" => {
                cfg.disc = Some(val(i).into());
                i += 1;
            }
            "--keys" => {
                cfg.keys = val(i).into();
                i += 1;
            }
            "--fuses" => {
                cfg.fuses = val(i).into();
                i += 1;
            }
            "--paused" => autorun = false,
            "--mute" => mute = true,
            "--lax" => cfg.strict = false,
            "--one-thread" => parallel = false,
            "--renderer" => {
                software = match val(i).as_str() {
                    "gpu" => false,
                    "software" => true,
                    other => {
                        eprintln!("--renderer {other}: gpu or software");
                        std::process::exit(2);
                    }
                };
                i += 1;
            }
            other => {
                eprintln!("unknown option {other}\nusage: xe-view [--nand FILE] [--keys FILE] [--fuses FILE] [--paused] [--mute] [--lax] [--hdd FILE [--hdd-scratch]] [--disc FILE.iso] [--renderer gpu|software] [--one-thread] [--load FILE.state]");
                std::process::exit(2);
            }
        }
        i += 1;
    }
    cfg.trace_len = 0;
    if !nand_given
        && let Some(p) = xe_boot::find_default_nand(std::path::Path::new("user")) {
            cfg.nand = p;
        }
    let snap = snap.map(|(p, _)| (p, after));
    let nand_name = cfg.nand.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();

    // The console draws with the same device as the window, so its picture
    // can go from one to the other.
    let mut wgpu_options = eframe::egui_wgpu::WgpuConfiguration::default();
    if !software && let eframe::egui_wgpu::WgpuSetup::CreateNew(new) = &mut wgpu_options.wgpu_setup {
        new.instance_descriptor.backends = host::BACKENDS;
        let usual = new.device_descriptor.clone();
        new.device_descriptor = std::sync::Arc::new(move |a| if host::suits(a).is_ok() { host::descriptor(a) } else { usual(a) });
        new.native_adapter_selector = Some(std::sync::Arc::new(|all, surface| {
            let shows = |a: &&wgpu::Adapter| surface.is_none_or(|s| a.is_surface_supported(s));
            let best = all.iter().filter(shows).min_by_key(|a| (host::suits(a).is_err(), host::rank(a)));
            best.cloned().ok_or_else(|| "no graphics card found".into())
        }));
    }
    let options = eframe::NativeOptions {
        wgpu_options,
        viewport: egui::ViewportBuilder::default().with_inner_size([1440.0, 900.0]).with_min_inner_size([1000.0, 640.0]),
        ..Default::default()
    };
    eframe::run_native(
        "xbox-eos",
        options,
        Box::new(move |cc| {
            style(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            let card = cc.wgpu_render_state.as_ref().filter(|_| !software).and_then(|r| match host::suits(&r.adapter) {
                Ok(()) => Some(host::Card::shared(&r.adapter, &r.device, &r.queue)),
                Err(e) => {
                    eprintln!("drawing in software: {e}");
                    None
                }
            });
            let cfg = worker::Config { boot: cfg, card, parallel, script };
            let sound = sound::Sound::new(mute);
            let worker = worker::spawn(cfg, resume, autorun, sound.queue.clone(), move || ctx.request_repaint());
            Ok(Box::new(Viewer { worker, sound, nand_name, t0: std::time::Instant::now(), snap, snap_requested: false, texture: None, handle: None, picture: None, tab: Tab::Screen, only_screen: false, input: input::Input::new(), controls: Default::default(), panel, bench: bench.map(|b| Bench { length: b, warm, out, started: None }) }))
        }),
    )
}

fn style(ctx: &egui::Context) {
    let mut v = egui::Visuals::dark();
    v.panel_fill = PANEL;
    v.window_fill = PANEL;
    v.extreme_bg_color = BG;
    v.faint_bg_color = CARD;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = AMBER.gamma_multiply(0.35);
    v.widgets.inactive.bg_fill = CARD;
    v.widgets.inactive.weak_bg_fill = CARD;
    v.widgets.hovered.weak_bg_fill = LINE;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
    ctx.set_visuals(v);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Screen,
    Machine,
}

/// Where F5 and F9 keep their state: console data, so in the user's folder.
const QUICK: &str = "user/out/quick.state";

struct Bench {
    length: f32,
    warm: f32,
    out: String,
    started: Option<std::time::Instant>,
}

struct Viewer {
    worker: Worker,
    sound: sound::Sound,
    nand_name: String,
    t0: std::time::Instant,
    /// Screenshot path and when to take it (seconds after start).
    snap: Option<(String, f32)>,
    snap_requested: bool,
    /// The console's picture on the host GPU, and which frame it shows.
    texture: Option<(egui::TextureId, std::sync::Arc<worker::Screen>)>,
    /// What `texture` belongs to when the console draws in software.
    handle: Option<egui::TextureHandle>,
    /// The same when it draws on the graphics card.
    picture: Option<egui::TextureId>,
    tab: Tab,
    only_screen: bool,
    input: input::Input,
    controls: input::Controls,
    panel: perf::Panel,
    bench: Option<Bench>,
}

impl Viewer {
    fn screenshot(&mut self, ctx: &egui::Context) {
        let Some((path, after)) = self.snap.clone() else { return };
        ctx.request_repaint_after(std::time::Duration::from_millis(200));
        if !self.snap_requested && self.t0.elapsed().as_secs_f32() >= after {
            self.snap_requested = true;
            let its = ctx.clone();
            ctx.request_screenshot(move |img| {
                let [w, h] = img.size;
                let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
                match image::RgbaImage::from_raw(w as u32, h as u32, bytes).map(|b| b.save(&path)) {
                    Some(Ok(())) => println!("saved {path}"),
                    Some(Err(e)) => eprintln!("{path}: {e}"),
                    None => eprintln!("screenshot had an unexpected size"),
                }
                its.send_viewport_cmd(egui::ViewportCommand::Close);
                its.request_repaint();
            });
        }
    }
}

impl Viewer {
    fn bench(&mut self, ctx: &egui::Context) {
        let Some(b) = &mut self.bench else { return };
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        if self.t0.elapsed().as_secs_f32() < b.warm {
            return;
        }
        let mut m = self.worker.meter.lock().unwrap();
        let Some(t) = b.started else {
            m.reset();
            b.started = Some(std::time::Instant::now());
            return;
        };
        if t.elapsed().as_secs_f32() < b.length {
            return;
        }
        let report = m.report();
        print!("{report}");
        for (path, text) in [(b.out.clone(), report), (format!("{}.csv", b.out), m.csv())] {
            if let Err(e) = std::fs::write(&path, text) {
                eprintln!("{path}: {e}");
            }
        }
        self.bench = None;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn send(&self, c: Cmd) {
        let _ = self.worker.tx.send(c);
    }
}

impl eframe::App for Viewer {
    // `ui` is not called while the window is minimized.
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.screenshot(ctx);
        self.bench(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let s = self.worker.snap.lock().unwrap().clone();
        if ui.input(|i| i.key_pressed(egui::Key::F3)) {
            self.panel = self.panel.next();
        }
        // Arrows and Enter belong to the console, not to a focused button.
        ui.memory_mut(|m| if let Some(id) = m.focused() { m.surrender_focus(id) });
        let controls = self.input.read(ui.ctx());
        if controls != self.controls {
            self.controls = controls;
            self.send(Cmd::Controls(controls));
        }
        if ui.input(|i| i.key_pressed(egui::Key::P)) {
            self.send(Cmd::Plug(!s.plugged));
        }

        if ui.input(|i| i.key_pressed(egui::Key::E)) {
            self.send(Cmd::Eject);
        }
        if let Some(p) = ui.input(|i| i.raw.dropped_files.last().map(|f| f.path().to_path_buf())) {
            self.send(Cmd::Disc(Some(p)));
        }

        let (mute, quieter, louder) = ui.input(|i| {
            (i.key_pressed(egui::Key::M), i.key_pressed(egui::Key::Minus), i.key_pressed(egui::Key::Equals))
        });
        self.sound.mute ^= mute;
        self.sound.volume = (self.sound.volume + 0.05 * (louder as i32 - quieter as i32) as f32).clamp(0.0, 1.0);
        self.sound.update();

        // Keyboard.
        let (space, step, step_k, reset) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::Space),
                i.key_pressed(egui::Key::S),
                i.key_pressed(egui::Key::N),
                i.key_pressed(egui::Key::R),
            )
        });
        if space {
            self.send(if s.state == RunState::Running { Cmd::Pause } else { Cmd::Run });
        }
        if step {
            self.send(Cmd::Step(1));
        }
        if step_k {
            self.send(Cmd::Step(1000));
        }
        if reset {
            self.send(Cmd::Reset);
        }
        let (tab, full, save, load) = ui.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::Tab),
                i.key_pressed(egui::Key::F),
                i.key_pressed(egui::Key::F5),
                i.key_pressed(egui::Key::F9),
            )
        });
        if tab {
            self.tab = if self.tab == Tab::Screen { Tab::Machine } else { Tab::Screen };
        }
        if full {
            self.only_screen = !self.only_screen;
        }
        if save {
            self.send(Cmd::Save(QUICK.into()));
        }
        if load {
            self.send(Cmd::Load(QUICK.into()));
        }
        self.upload(ui.ctx(), frame);
        if self.only_screen && s.error.is_none() {
            egui::CentralPanel::default().frame(egui::Frame::new().fill(Color32::BLACK)).show(ui, |ui| self.screen(ui, &s));
            return;
        }

        egui::Panel::top("bar")
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::symmetric(16, 10)))
            .show(ui, |ui| self.top_bar(ui, &s));

        egui::Panel::top("journey")
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin { left: 16, right: 16, top: 4, bottom: 14 }))
            .show(ui, |ui| journey(ui, &s, self.t0.elapsed().as_secs_f32()));

        if let Some(e) = &s.error {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Could not start the machine").size(20.0).color(RED));
                    ui.add_space(8.0);
                    ui.label(RichText::new(e).monospace());
                    ui.add_space(8.0);
                    ui.label(RichText::new("Expected user/nand.bin, user/keys.toml and user/fuses.txt (or pass --nand/--keys/--fuses).").color(DIM));
                });
            });
            return;
        }

        egui::Panel::left("signals")
            .resizable(true)
            .default_size(270.0)
            .frame(egui::Frame::new().fill(PANEL).inner_margin(12))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().id_salt("left").show(ui, |ui| signals(ui, &s));
            });

        egui::Panel::right("devices")
            .resizable(true)
            .default_size(380.0)
            .frame(egui::Frame::new().fill(PANEL).inner_margin(12))
            .show(ui, |ui| {
                egui::ScrollArea::vertical().id_salt("right").show(ui, |ui| devices(ui, &s));
            });

        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG).inner_margin(12)).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut self.tab, Tab::Screen, "Screen");
                ui.selectable_value(&mut self.tab, Tab::Machine, "Machine");
                let (word, col) = if s.plugged { ("controller plugged in", TEAL) } else { ("no controller", DIM) };
                ui.label(RichText::new(format!("{word} (P)")).size(11.0).color(col));
                self.volume(ui);
                self.drives(ui, &s.drives);
                ui.label(RichText::new("Tab switches, F shows only the screen").size(11.0).color(DIM));
            });
            ui.add_space(6.0);
            match self.tab {
                Tab::Screen => {
                    ui.label(RichText::new(input::HELP).size(11.0).color(DIM));
                    self.screen(ui, &s);
                }
                Tab::Machine => {
                    egui::ScrollArea::vertical().id_salt("center").show(ui, |ui| {
                        threads(ui, &s);
                        cpu_view(ui, &s);
                        if !s.uart.is_empty() {
                            section(ui, "Serial port", "what the console prints");
                            card(ui, |ui| ui.label(mono(&s.uart, TEXT)));
                        }
                    });
                }
            }
        });
    }
}

impl Viewer {
    fn upload(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let Some(screen) = &self.worker.shown.get() else {
            self.texture = None;
            return;
        };
        if self.texture.as_ref().is_some_and(|(_, shown)| std::sync::Arc::ptr_eq(shown, screen)) {
            return;
        }
        let id = match &screen.picture {
            worker::Picture::Rgba(rgba) => {
                let image = egui::ColorImage::from_rgba_unmultiplied([screen.width as usize, screen.height as usize], rgba);
                let new = || ctx.load_texture("screen", egui::ColorImage::example(), egui::TextureOptions::LINEAR);
                let handle = self.handle.get_or_insert_with(new);
                handle.set(image, egui::TextureOptions::LINEAR);
                handle.id()
            }
            worker::Picture::Card(view) => {
                let Some(r) = frame.wgpu_render_state() else { return };
                let mut renderer = r.renderer.write();
                match self.picture {
                    Some(id) => {
                        renderer.update_egui_texture_from_wgpu_texture(&r.device, view, wgpu::FilterMode::Linear, id);
                        id
                    }
                    None => *self.picture.insert(renderer.register_native_texture(&r.device, view, wgpu::FilterMode::Linear)),
                }
            }
        };
        self.texture = Some((id, screen.clone()));
        self.worker.meter.lock().unwrap().show();
    }

    /// The console's picture, as large as fits.
    fn screen(&self, ui: &mut egui::Ui, s: &Snapshot) {
        let (rect, _) = ui.allocate_exact_size(ui.available_size(), Sense::hover());
        let p = ui.painter();
        p.rect_filled(rect, 0.0, Color32::BLACK);
        let Some((t, f)) = &self.texture else {
            p.text(rect.center(), egui::Align2::CENTER_CENTER, "No picture yet", FontId::proportional(16.0), DIM);
            return;
        };
        let k = (rect.width() / f.width as f32).min(rect.height() / f.height as f32);
        let at = egui::Rect::from_center_size(rect.center(), vec2(f.width as f32 * k, f.height as f32 * k));
        p.image(*t, at, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
        perf::draw(p, rect, self.panel, &self.worker.meter.lock().unwrap());
        if !self.only_screen {
            let note = format!("{}x{}  {:.0} frames per second  {:.0}% speed", f.width, f.height, s.fps, 100.0 * s.speed);
            p.text(rect.left_top() + vec2(8.0, 6.0), egui::Align2::LEFT_TOP, note, FontId::monospace(11.0), DIM);
        }
    }

    fn volume(&mut self, ui: &mut egui::Ui) {
        if let Some(e) = &self.sound.trouble {
            ui.label(RichText::new("no sound").size(11.0).color(RED)).on_hover_text(e);
            return;
        }
        let word = if self.sound.mute { "Unmute (M)" } else { "Mute (M)" };
        if ui.small_button(word).clicked() {
            self.sound.mute ^= true;
        }
        let show = |v: f64, _| format!("{:.0}%", 100.0 * v);
        ui.spacing_mut().slider_width = 80.0;
        ui.add_enabled(!self.sound.mute, egui::Slider::new(&mut self.sound.volume, 0.0..=1.0).custom_formatter(show))
            .on_hover_text("Volume (- and =)");
    }

    fn drives(&self, ui: &mut egui::Ui, d: &worker::Drives) {
        let button = if d.tray_open { "Close tray (E)" } else { "Open tray (E)" };
        if ui.small_button(button).clicked() {
            self.send(Cmd::Eject);
        }
        let disc = d.disc.as_deref().unwrap_or("no disc, drop an .iso here");
        ui.label(RichText::new(disc).size(11.0).color(if d.disc.is_some() { TEAL } else { DIM }));
        if d.disc.is_some() && ui.small_button("Take out").clicked() {
            self.send(Cmd::Disc(None));
        }
    }

    fn top_bar(&self, ui: &mut egui::Ui, s: &Snapshot) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("xbox-eos").size(22.0).strong().color(AMBER));
            ui.add_space(6.0);
            ui.label(RichText::new(format!("{}  ·  {}", self.nand_name, s.chain)).color(DIM));
            ui.add_space(18.0);
            let running = s.state == RunState::Running;
            let run_label = if running { "Pause (Space)" } else { "Run (Space)" };
            if ui.add_enabled(s.state != RunState::Halted, egui::Button::new(run_label).min_size(vec2(86.0, 26.0))).clicked() {
                self.send(if running { Cmd::Pause } else { Cmd::Run });
            }
            if ui.add_enabled(s.state != RunState::Halted, egui::Button::new("Step (S)")).clicked() {
                self.send(Cmd::Step(1));
            }
            if ui.add_enabled(s.state != RunState::Halted, egui::Button::new("+1000 (N)")).clicked() {
                self.send(Cmd::Step(1000));
            }
            if ui.button("Restart (R)").clicked() {
                self.send(Cmd::Reset);
            }
            if ui.button("Save (F5)").clicked() {
                self.send(Cmd::Save(QUICK.into()));
            }
            if ui.button("Load (F9)").clicked() {
                self.send(Cmd::Load(QUICK.into()));
            }

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (txt, col) = match s.state {
                    RunState::Starting => ("STARTING", DIM),
                    RunState::Running => ("RUNNING", TEAL),
                    RunState::Paused => ("PAUSED", AMBER),
                    RunState::Halted => ("STOPPED", RED),
                };
                pill(ui, txt, col);
                ui.add_space(14.0);
                stat(ui, "instructions", &human(s.icount));
                ui.add_space(14.0);
                stat(ui, "MIPS", &format!("{:.1}", s.mips));
                ui.add_space(6.0);
                sparkline(ui, &s.mips_history);
                ui.add(egui::Label::new(RichText::new(&s.message).size(11.0).color(DIM)).truncate());
            });
        });
    }
}

fn pill(ui: &mut egui::Ui, text: &str, col: Color32) {
    egui::Frame::new()
        .fill(col.gamma_multiply(0.18))
        .stroke(Stroke::new(1.0, col))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(10, 3))
        .show(ui, |ui| {
            ui.label(RichText::new(text).color(col).strong().size(12.0));
        });
}

fn stat(ui: &mut egui::Ui, label: &str, value: &str) {
    // Right-to-left layout: the label goes first so it lands on the right.
    ui.label(RichText::new(label).size(11.0).color(DIM));
    ui.label(RichText::new(value).size(16.0).monospace().color(TEXT));
}

fn sparkline(ui: &mut egui::Ui, hist: &[f32]) {
    let (rect, _) = ui.allocate_exact_size(vec2(120.0, 28.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 3.0, CARD);
    if hist.len() < 2 {
        return;
    }
    let max = hist.iter().cloned().fold(1.0f32, f32::max);
    let pts: Vec<egui::Pos2> = hist
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = rect.left() + 3.0 + (rect.width() - 6.0) * i as f32 / (hist.len() - 1) as f32;
            let y = rect.bottom() - 3.0 - (rect.height() - 6.0) * v / max;
            egui::pos2(x, y)
        })
        .collect();
    p.add(egui::Shape::line(pts, Stroke::new(1.5, TEAL)));
}

/// The boot path as a track of stations; reached ones glow amber, the
/// live one pulses teal.
fn journey(ui: &mut egui::Ui, s: &Snapshot, t: f32) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 74.0), Sense::hover());
    let p = ui.painter();
    let n = JOURNEY.len();
    let step = (rect.width() - 80.0) / (n - 1) as f32;
    let y = rect.top() + 22.0;
    let reached_at = |st: Option<Stage>| -> Option<u64> {
        match st {
            None => Some(0),
            Some(st) => s.stages.iter().find(|x| x.1 == st).map(|x| x.0),
        }
    };
    let furthest = (0..n).rev().find(|&i| reached_at(JOURNEY[i].0).is_some()).unwrap_or(0);
    let x_of = |i: usize| rect.left() + 40.0 + step * i as f32;
    // Track.
    p.line_segment([egui::pos2(x_of(0), y), egui::pos2(x_of(n - 1), y)], Stroke::new(2.0, LINE));
    p.line_segment([egui::pos2(x_of(0), y), egui::pos2(x_of(furthest), y)], Stroke::new(3.0, AMBER));
    for (i, (st, name, desc)) in JOURNEY.iter().enumerate() {
        let x = x_of(i);
        let at = reached_at(*st);
        let live = st.is_some_and(|st| st == s.stage) && s.state != RunState::Starting;
        let c = egui::pos2(x, y);
        if live {
            let pulse = 0.5 + 0.5 * (t * 4.0).sin();
            p.circle_stroke(c, 11.0 + 3.0 * pulse, Stroke::new(1.5, TEAL.gamma_multiply(0.4 + 0.6 * pulse)));
            p.circle_filled(c, 8.0, TEAL);
            ui.ctx().request_repaint();
        } else if at.is_some() {
            p.circle_filled(c, 7.0, AMBER);
        } else {
            p.circle_filled(c, 7.0, CARD);
            p.circle_stroke(c, 7.0, Stroke::new(1.5, LINE));
        }
        let col = if live {
            TEAL
        } else if at.is_some() {
            TEXT
        } else {
            DIM
        };
        p.text(egui::pos2(x, y + 16.0), egui::Align2::CENTER_TOP, *name, FontId::proportional(13.0), col);
        let sub = match at {
            Some(0) if st.is_none() => "emulated".to_string(),
            Some(a) => format!("@ {}", human(a)),
            None => desc.to_string(),
        };
        p.text(egui::pos2(x, y + 33.0), egui::Align2::CENTER_TOP, sub, FontId::monospace(10.5), DIM);
    }
}

fn section(ui: &mut egui::Ui, title: &str, extra: &str) {
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(title.to_uppercase()).size(11.0).strong().color(AMBER));
        if !extra.is_empty() {
            ui.label(RichText::new(extra).size(10.5).color(DIM));
        }
    });
    ui.add_space(2.0);
}

fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(CARD)
        .corner_radius(6)
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn mono(text: impl Into<String>, col: Color32) -> RichText {
    RichText::new(text).monospace().size(12.0).color(col)
}

fn signals(ui: &mut egui::Ui, s: &Snapshot) {
    section(ui, "Now", "");
    card(ui, |ui| {
        ui.label(RichText::new(s.stage.name()).size(15.0).color(TEAL));
        let mode = if s.msr & (1 << 60) != 0 {
            "hypervisor mode"
        } else if s.msr & (1 << 14) != 0 {
            "user mode"
        } else {
            "supervisor mode"
        };
        let tr = if s.msr & 0x30 != 0 { "translation on" } else { "real addressing" };
        let bits = if s.msr >> 63 != 0 { "64-bit" } else { "32-bit" };
        ui.label(RichText::new(format!("{mode} · {tr} · {bits}")).color(DIM));
        if let Some(stop) = &s.stop {
            ui.add_space(6.0);
            ui.label(RichText::new("Stopped").color(RED).strong());
            ui.label(mono(stop, TEXT));
        }
    });

    section(ui, "POST codes", "newest first");
    card(ui, |ui| {
        if s.post.is_empty() {
            ui.label(RichText::new("none yet").color(DIM));
        }
        for (i, (code, at, stage)) in s.post.iter().rev().enumerate() {
            let last = i == 0;
            ui.horizontal(|ui| {
                ui.label(mono(format!("{code:02X}"), if last { TEAL } else { AMBER }));
                let name = xe_machine::post_name(*code);
                let name = match (name, stage) {
                    ("", Stage::Other) => String::new(),
                    ("", _) => format!("from {}", stage.short()),
                    _ => name.to_string(),
                };
                ui.label(RichText::new(name).color(if last { TEXT } else { DIM }));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if *at != 0 {
                        ui.label(mono(human(*at), DIM));
                    }
                });
            });
        }
    });

    section(ui, "Boot stages", "first arrival");
    card(ui, |ui| {
        for (at, st) in &s.stages {
            ui.horizontal(|ui| {
                ui.label(RichText::new(st.name()).color(if *st == s.stage { TEAL } else { TEXT }));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(mono(human(*at), DIM));
                });
            });
        }
    });

    section(ui, "Emulator stand-ins", "where the emulator acts for missing hardware");
    card(ui, |ui| {
        for n in &s.notes {
            ui.label(RichText::new(n).size(11.5).color(DIM));
        }
        for (at, what) in &s.hle {
            ui.label(RichText::new(format!("@{}  {what}", human(*at))).size(11.5));
        }
    });
}

fn devices(ui: &mut egui::Ui, s: &Snapshot) {
    section(ui, "System controller", &format!("{} messages", s.smc_total));
    card(ui, |ui| {
        if s.smc.is_empty() {
            ui.label(RichText::new("quiet").color(DIM));
        }
        for m in s.smc.iter().take(12) {
            let col = if m.starts_with("CPU") { BLUE } else { TEAL };
            ui.add(egui::Label::new(mono(m, col).size(11.0)).truncate());
        }
    });

    let d = &s.drives;
    section(ui, "Drives", "");
    card(ui, |ui| {
        let hdd = d.hdd.map_or("no hard drive".into(), |[r, w]| format!("hard drive: {}B read, {}B written", human(r), human(w)));
        ui.label(mono(hdd, if d.hdd.is_some() { TEXT } else { DIM }));
        ui.label(mono(format!("DVD drive: {}B read", human(d.disc_read)), TEXT));
        for t in &d.trouble {
            ui.label(mono(t, RED));
        }
    });

    section(ui, "Busiest device pages", "reads / writes");
    card(ui, |ui| {
        let max = s.hot_pages.iter().map(|h| h.1 + h.2).max().unwrap_or(1).max(1);
        for &(page, r, w) in &s.hot_pages {
            ui.horizontal(|ui| {
                ui.label(mono(format!("{page:011x}"), TEXT));
                let (rect, _) = ui.allocate_exact_size(vec2(140.0, 10.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(rect, 2.0, BG);
                let rw = rect.width() * r as f32 / max as f32;
                let ww = rect.width() * w as f32 / max as f32;
                p.rect_filled(egui::Rect::from_min_size(rect.min, vec2(rw, rect.height())), 2.0, TEAL.gamma_multiply(0.8));
                p.rect_filled(
                    egui::Rect::from_min_size(egui::pos2(rect.left() + rw, rect.top()), vec2(ww, rect.height())),
                    2.0,
                    AMBER.gamma_multiply(0.8),
                );
                ui.label(mono(format!("{} / {}", human(r), human(w)), DIM).size(11.0));
            });
        }
    });

    section(ui, "Device traffic", "newest first");
    card(ui, |ui| {
        for a in s.accesses.iter().take(40) {
            ui.horizontal(|ui| {
                ui.label(mono(if a.write { "W" } else { "R" }, if a.write { AMBER } else { TEAL }));
                ui.label(mono(format!("{:011x}", a.addr), TEXT));
                ui.label(mono(format!("{}B", a.size), DIM));
                ui.label(mono(format!("{:#x}", a.value), DIM));
            });
        }
    });
}

fn threads(ui: &mut egui::Ui, s: &Snapshot) {
    section(ui, "Hardware threads", "three cores, two each");
    card(ui, |ui| {
        egui::Grid::new("threads").num_columns(4).spacing(vec2(18.0, 3.0)).show(ui, |ui| {
            for (n, t) in s.threads.iter().enumerate() {
                let (word, col) = if t.running { ("running", TEAL) } else { ("asleep", DIM) };
                ui.label(mono(format!("{n}"), AMBER));
                ui.label(RichText::new(word).color(col));
                ui.label(mono(format!("{:08x}", t.pc), if t.running { TEXT } else { DIM }));
                ui.label(RichText::new(t.stage.name()).color(DIM));
                ui.label(mono(human(t.icount), DIM));
                ui.end_row();
            }
        });
    });
}

fn cpu_view(ui: &mut egui::Ui, s: &Snapshot) {
    ui.columns(2, |cols| {
        let ui = &mut cols[0];
        section(ui, "Code at PC", &format!("{:#x}", s.pc));
        card(ui, |ui| {
            for (ea, w, text) in &s.code {
                let here = *ea == s.pc;
                ui.horizontal(|ui| {
                    ui.label(mono(if here { "▶" } else { " " }, TEAL));
                    ui.label(mono(format!("{:08x}", ea), if here { TEAL } else { DIM }));
                    ui.label(mono(format!("{w:08x}"), DIM).size(11.0));
                    ui.label(mono(text, if here { TEXT } else { TEXT.gamma_multiply(0.75) }));
                });
            }
        });

        let ui = &mut cols[1];
        section(ui, "Registers", &format!("TLB {} · SLB {}", s.tlb_len, s.slb_len));
        card(ui, |ui| {
            egui::Grid::new("gpr").num_columns(4).spacing(vec2(6.0, 1.0)).show(ui, |ui| {
                for row in 0..16 {
                    for col in 0..2 {
                        let r = row + col * 16;
                        let v = s.gpr[r];
                        ui.label(mono(format!("r{r}"), DIM).size(11.0));
                        ui.label(mono(format!("{v:016x}"), if v == 0 { DIM } else { TEXT }).size(11.0));
                    }
                    ui.end_row();
                }
            });
            ui.add_space(6.0);
            egui::Grid::new("spr").num_columns(4).spacing(vec2(6.0, 1.0)).show(ui, |ui| {
                let sprs = [
                    ("pc", s.pc),
                    ("msr", s.msr),
                    ("lr", s.lr),
                    ("ctr", s.ctr),
                    ("srr0", s.srr0),
                    ("srr1", s.srr1),
                    ("hrmor", s.hrmor),
                    ("cr", s.cr as u64),
                ];
                for pair in sprs.chunks(2) {
                    for (n, v) in pair {
                        ui.label(mono(*n, AMBER).size(11.0));
                        ui.label(mono(format!("{v:016x}"), TEXT).size(11.0));
                    }
                    ui.end_row();
                }
            });
        });

        section(ui, "Recent flow", "last instructions executed");
        card(ui, |ui| {
            for (pc, _, text) in &s.flow {
                ui.horizontal(|ui| {
                    ui.label(mono(format!("{pc:08x}"), DIM));
                    ui.label(mono(text, TEXT.gamma_multiply(0.8)));
                });
            }
        });
    });
}

/// 1234 -> "1.2K", 305_860_465 -> "305.9M".
fn human(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}K", n as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1}M", n as f64 / 1e6),
        _ => format!("{:.2}B", n as f64 / 1e9),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_benchmark_ends_while_the_window_is_hidden() {
        let out = std::env::temp_dir().join(format!("xe-view-bench-{}.txt", std::process::id()));
        let boot = xe_boot::BootConfig { nand: "no such file".into(), ..Default::default() };
        let cfg = worker::Config { boot, card: None, parallel: false, script: Vec::new() };
        let sound = sound::Sound::new(true);
        let worker = worker::spawn(cfg, None, false, sound.queue.clone(), || ());
        let bench = Bench { length: 0.0, warm: 0.0, out: out.to_string_lossy().into_owned(), started: None };
        let mut v = Viewer { worker, sound, nand_name: String::new(), t0: std::time::Instant::now(), snap: None, snap_requested: false, texture: None, handle: None, picture: None, tab: Tab::Screen, only_screen: false, input: input::Input::new(), controls: Default::default(), panel: perf::Panel::Off, bench: Some(bench) };
        // eframe calls nothing but this for a window that is minimized.
        let ctx = egui::Context::default();
        let mut tick = || ctx.run_logic(&Default::default(), |ctx| eframe::App::logic(&mut v, ctx, &mut eframe::Frame::_new_kittest()));
        tick();
        let sent = tick().viewport_commands;
        let written = std::fs::read(&out).is_ok();
        let _ = std::fs::remove_file(&out);
        let _ = std::fs::remove_file(out.with_extension("txt.csv"));
        assert!(written);
        assert!(sent.values().flatten().any(|c| *c == egui::ViewportCommand::Close));
    }
}
