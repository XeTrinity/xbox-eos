//! Measures frame times for a while and closes the window.

use std::time::{Duration, Instant};

use eframe::egui;

use crate::perf::Meter;

pub struct Bench {
    length: f32,
    warm: f32,
    out: String,
    started: Option<Instant>,
    pub done: bool,
}

impl Bench {
    pub fn new(length: f32, warm: f32, out: String) -> Self {
        Bench { length, warm, out, started: None, done: false }
    }

    /// `t0` is when the app started.
    pub fn update(&mut self, ctx: &egui::Context, t0: Instant, m: &mut Meter) {
        ctx.request_repaint_after(Duration::from_millis(100));
        if self.done || t0.elapsed().as_secs_f32() < self.warm {
            return;
        }
        let Some(t) = self.started else {
            m.reset();
            self.started = Some(Instant::now());
            return;
        };
        if t.elapsed().as_secs_f32() < self.length {
            return;
        }
        let report = m.report();
        print!("{report}");
        for (path, text) in [(self.out.clone(), report), (format!("{}.csv", self.out), m.csv())] {
            if let Err(e) = std::fs::write(&path, text) {
                eprintln!("{path}: {e}");
            }
        }
        self.done = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}
