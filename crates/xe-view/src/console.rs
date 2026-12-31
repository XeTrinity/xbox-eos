//! The console as the app holds it: off, on, or on its way out, and the
//! picture it sends.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use eframe::egui::{self, Rect, Ui, pos2, vec2};
use xe_boot::BootConfig;
use xe_gpu::host::Card;
use xe_machine::menu;

use crate::perf::Meter;
use crate::sound::Queue;
use crate::step::Step;
use crate::worker::{self, Cmd, RunState, Snapshot, Worker};

/// What to start the console with.
pub struct Launch {
    pub boot: BootConfig,
    pub resume: Option<PathBuf>,
    pub paused: bool,
    pub parallel: bool,
    pub card: Result<Option<Card>, String>,
    pub script: Vec<(f64, String, i32)>,
    pub menu: Option<menu::Shown>,
    pub warn: Sender<String>,
}

#[derive(Default)]
pub struct Console {
    step: Arc<Step>,
    worker: Option<Worker>,
    /// The one before, which still holds its drives.
    leaving: Option<JoinHandle<()>>,
    waiting: Option<Launch>,
    pub snap: Snapshot,
    /// The console's picture on the host's card, and which one it is.
    texture: Option<(egui::TextureId, Arc<worker::Screen>)>,
    drawn: worker::Drawn,
    /// What `texture` belongs to when the console draws in software.
    handle: Option<egui::TextureHandle>,
    /// The same when it draws on the graphics card.
    native: Option<egui::TextureId>,
    crash: Option<String>,
    /// Where the picture was painted last.
    pub shown_at: Option<Rect>,
    /// A picture being taken for the library.
    pub cover: Option<Receiver<Result<(), String>>>,
}

/// What the emulator thread said when it broke down.
pub static PANIC: Mutex<Option<String>> = Mutex::new(None);

impl Console {
    pub fn new(step: Arc<Step>) -> Console {
        Console { step, ..Default::default() }
    }

    pub fn on(&self) -> bool {
        self.worker.is_some() || self.waiting.is_some()
    }

    /// Whether it is about to start, with what it was given then.
    pub fn about_to_start(&self) -> bool {
        self.waiting.is_some()
    }

    pub fn running(&self) -> bool {
        self.on() && matches!(self.snap.state, RunState::Running | RunState::Starting) && self.trouble().is_none()
    }

    /// Whether turning it off can lose something.
    pub fn can_lose(&self) -> bool {
        self.on() && self.trouble().is_none()
    }

    /// Why the console does not go on, in the emulator's words.
    pub fn trouble(&self) -> Option<&str> {
        [&self.crash, &self.snap.error, &self.snap.stop].into_iter().flatten().next().map(String::as_str)
    }

    /// Whether it never got as far as starting.
    pub fn never_started(&self) -> bool {
        self.snap.error.is_some()
    }

    pub fn start(&mut self, launch: Launch) {
        self.stop();
        self.waiting = Some(launch);
    }

    pub fn stop(&mut self) {
        self.waiting = None;
        self.texture = None;
        self.crash = None;
        self.snap = Snapshot::default();
        if let Some(w) = self.worker.take() {
            drop(w.tx);
            self.leaving = Some(w.thread);
        }
    }

    /// Wait for the machine to let go of everything.
    pub fn wait(&mut self) {
        if let Some(t) = self.leaving.take() {
            let _ = t.join();
        }
    }

    pub fn send(&self, c: Cmd) {
        if let Some(w) = &self.worker {
            let _ = w.tx.send(c);
        }
    }

    pub fn update(&mut self, ctx: &egui::Context, frame: &eframe::Frame, sound: &Arc<Mutex<Queue>>) {
        if self.leaving.as_ref().is_some_and(JoinHandle::is_finished) {
            self.leaving = None;
        }
        if self.leaving.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(20));
        } else if let Some(l) = self.waiting.take() {
            let step = self.step.clone();
            let cfg = worker::Config { boot: l.boot, card: l.card, parallel: l.parallel, script: l.script, menu: l.menu, warn: l.warn };
            sound.lock().unwrap_or_else(PoisonError::into_inner).clear();
            self.worker = Some(worker::spawn(cfg, l.resume, !l.paused, sound.clone(), move || step.news()));
        }
        let Some(w) = &self.worker else { return };
        self.snap = w.snap.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if w.thread.is_finished() && self.crash.is_none() {
            let what = PANIC.lock().unwrap_or_else(PoisonError::into_inner).take();
            self.crash = Some(what.unwrap_or_else(|| "the emulator thread ended".into()));
        }
        self.upload(ctx, frame);
    }

    fn upload(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        let Some((screen, drawn)) = self.worker.as_ref().and_then(|w| w.shown.get()) else {
            self.texture = None;
            return;
        };
        if self.texture.as_ref().is_some_and(|(_, shown)| Arc::ptr_eq(shown, &screen)) {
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
                match self.native {
                    Some(id) => {
                        renderer.update_egui_texture_from_wgpu_texture(&r.device, view, wgpu::FilterMode::Linear, id);
                        id
                    }
                    None => *self.native.insert(renderer.register_native_texture(&r.device, view, wgpu::FilterMode::Linear)),
                }
            }
        };
        self.texture = Some((id, screen));
        if std::mem::replace(&mut self.drawn, drawn) != drawn
            && let Some(mut m) = self.meter()
        {
            m.show();
        }
    }

    pub fn meter(&self) -> Option<MutexGuard<'_, Meter>> {
        self.worker.as_ref().map(|w| w.meter.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn has_picture(&self) -> bool {
        self.texture.is_some()
    }

    /// The console's picture, as large as fits in `rect`. Returns where it is.
    pub fn paint(&self, ui: &Ui, rect: Rect, dim: f32) -> Option<Rect> {
        let (t, f) = self.texture.as_ref()?;
        let k = (rect.width() / f.width as f32).min(rect.height() / f.height as f32);
        let at = Rect::from_center_size(rect.center(), vec2(f.width as f32 * k, f.height as f32 * k));
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        ui.painter().image(*t, at, uv, egui::Color32::WHITE.gamma_multiply(dim));
        Some(at)
    }
}
