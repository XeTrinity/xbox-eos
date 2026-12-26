//! How evenly the console's pictures reach the window, and what held them up.
//!
//! Three clocks tell different troubles apart: when pictures were shown, when
//! the emulator finished them, and how far apart they are for the console. If
//! only the last is uneven, the game itself drops frames, as it would on the
//! real thing.

use std::collections::VecDeque;
use std::fmt::Write;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, FontId, Stroke, pos2, vec2};
use xe_gpu::host::Timings;

/// Time base ticks a millisecond.
const TICKS: f32 = 50e3;
/// How far back the panel looks.
const SPAN: Duration = Duration::from_secs(10);
const KEPT: usize = 200_000;

/// What the emulator did over some time.
#[derive(Clone, Copy, Default, Debug)]
pub struct Work {
    /// Milliseconds spent running, and waiting for the clock.
    pub ran: f32,
    pub waited: f32,
    /// Shader programs made for the graphics card, and how long that took.
    pub shaders: u32,
    pub shader_ms: f32,
    /// Waiting for the drawing thread.
    pub blocked_ms: f32,
    /// What the drawing thread and the graphics card worked. They do so beside
    /// everything else, so whichever is nearly as long as a frame holds it up.
    pub drawing_ms: f32,
    pub card_ms: f32,
    /// Pieces of program code recompiled.
    pub compiled: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub at: Instant,
    pub ms: f32,
    pub work: Work,
}

/// A picture the console has made.
#[derive(Clone, Copy, Debug)]
pub struct Made {
    pub at: Instant,
    pub console: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SoundState {
    /// Milliseconds of sound between the console and the sound card.
    pub delay: f32,
    /// Times the sound ran out.
    pub gaps: u32,
}

#[derive(Default)]
pub struct Meter {
    pub shown: VecDeque<Frame>,
    pub made: VecDeque<Made>,
    pub sound: VecDeque<(Instant, SoundState)>,
    work: Work,
    last: Option<Instant>,
    seen: [u64; 5],
    timings: Option<Arc<Timings>>,
}

/// How long frames took.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Summary {
    pub frames: usize,
    pub fps: f32,
    pub median: f32,
    /// 99 and 99.9 of 100 frames took less.
    pub p99: f32,
    pub p999: f32,
    pub worst: f32,
    pub hitches: usize,
}

pub fn fps(ms: f32) -> f32 {
    if ms > 0.0 { 1000.0 / ms } else { 0.0 }
}

/// A frame that a player notices: much longer than the usual one.
fn hitch(ms: f32, median: f32) -> bool {
    ms > 1.5 * median && ms > median + 4.0
}

impl Summary {
    pub fn of(times: impl Iterator<Item = f32>) -> Summary {
        let mut t: Vec<f32> = times.collect();
        if t.is_empty() {
            return Summary::default();
        }
        t.sort_by(f32::total_cmp);
        let at = |share: f64| t[((t.len() as f64 * share).ceil() as usize).clamp(1, t.len()) - 1];
        let median = at(0.5);
        Summary {
            frames: t.len(),
            fps: fps(t.iter().sum::<f32>() / t.len() as f32),
            median,
            p99: at(0.99),
            p999: at(0.999),
            worst: t[t.len() - 1],
            hitches: t.iter().filter(|&&ms| hitch(ms, median)).count(),
        }
    }
}

fn millis(d: Duration) -> f32 {
    d.as_secs_f32() * 1e3
}

impl Meter {
    pub fn new(timings: Option<Arc<Timings>>) -> Meter {
        Meter { timings, ..Default::default() }
    }

    pub fn reset(&mut self) {
        *self = Meter { timings: self.timings.take(), seen: self.seen, ..Default::default() };
    }

    pub fn ran(&mut self, ran: Duration, compiled: u64) {
        self.work.ran += millis(ran);
        self.work.compiled += compiled as u32;
    }

    pub fn waited(&mut self, d: Duration) {
        self.work.waited += millis(d);
    }

    pub fn made(&mut self, m: Made) {
        // Loading a state can turn the console's clock back.
        if self.made.back().is_some_and(|l| m.console < l.console) {
            self.made.clear();
        }
        push(&mut self.made, m);
    }

    pub fn sound(&mut self, s: SoundState) {
        push(&mut self.sound, (Instant::now(), s));
    }

    /// A new picture is on its way to the window.
    pub fn show(&mut self) {
        let now = Instant::now();
        let mut work = std::mem::take(&mut self.work);
        if let Some(t) = &self.timings {
            let new = [&t.pipelines, &t.pipeline_nanos, &t.blocked_nanos, &t.drawing_nanos, &t.card_nanos].map(|n| n.load(Relaxed));
            let d: [u64; 5] = std::array::from_fn(|i| new[i].saturating_sub(self.seen[i]));
            self.seen = new;
            work.shaders = d[0] as u32;
            [work.shader_ms, work.blocked_ms, work.drawing_ms, work.card_ms] = [d[1], d[2], d[3], d[4]].map(|n| n as f32 / 1e6);
        }
        if let Some(last) = self.last.replace(now) {
            push(&mut self.shown, Frame { at: now, ms: millis(now - last), work });
        }
    }

    /// The time between pictures: shown, made, and by the console's clock.
    pub fn summaries(&self, from: Instant) -> [Summary; 3] {
        let made: Vec<Made> = self.made.iter().filter(|m| m.at >= from).copied().collect();
        let gaps = |f: &dyn Fn(&Made, &Made) -> f32| Summary::of(made.windows(2).map(|w| f(&w[0], &w[1])));
        [
            Summary::of(self.shown.iter().filter(|f| f.at >= from).map(|f| f.ms)),
            gaps(&|a, b| millis(b.at - a.at)),
            gaps(&|a, b| (b.console - a.console) as f32 / TICKS),
        ]
    }

    /// The console's time over real time.
    pub fn speed(&self, from: Instant) -> f32 {
        let i = self.made.partition_point(|m| m.at < from);
        match (self.made.get(i), self.made.back()) {
            (Some(a), Some(b)) if b.at > a.at => (b.console - a.console) as f32 / TICKS / millis(b.at - a.at),
            _ => 0.0,
        }
    }

    /// Everything measured, in words.
    pub fn report(&self) -> String {
        let Some(from) = self.shown.front().map(|f| f.at) else { return "no pictures were shown\n".into() };
        let mut s = String::new();
        let all = self.summaries(from);
        let _ = writeln!(
            s,
            "{:<9}{:>7}{:>8}{:>9}{:>9}{:>9}{:>9}{:>9}",
            "", "frames", "fps", "median", "1% low", "0.1% low", "worst", "hitches"
        );
        for (name, m) in ["shown", "made", "console"].iter().zip(all) {
            let _ = writeln!(
                s,
                "{name:<9}{:>7}{:>8.1}{:>7.1}ms{:>9.1}{:>9.1}{:>7.1}ms{:>9}",
                m.frames,
                m.fps,
                m.median,
                fps(m.p99),
                fps(m.p999),
                m.worst,
                m.hitches
            );
        }
        let delays = Summary::of(self.sound.iter().map(|x| x.1.delay));
        let gaps = self.sound.back().map_or(0, |b| b.1.gaps) - self.sound.front().map_or(0, |a| a.1.gaps);
        let _ = writeln!(
            s,
            "speed {:.1}%, sound {:.0} ms late (99% under {:.0}, worst {:.0}), ran out {gaps} times",
            100.0 * self.speed(from),
            delays.median,
            delays.p99,
            delays.worst
        );
        let mean = |f: &dyn Fn(&Work) -> f32| self.shown.iter().map(|x| f(&x.work)).sum::<f32>() / self.shown.len() as f32;
        let _ = writeln!(
            s,
            "a frame: console {:.1} ms, of it {:.1} behind the drawing thread; drawing thread {:.1} ms, graphics card {:.1} ms",
            mean(&|w| w.ran),
            mean(&|w| w.blocked_ms),
            mean(&|w| w.drawing_ms),
            mean(&|w| w.card_ms)
        );
        let mut late: Vec<&Frame> = self.shown.iter().filter(|f| hitch(f.ms, all[0].median)).collect();
        late.sort_by(|a, b| b.ms.total_cmp(&a.ms));
        for f in late.iter().take(12) {
            let _ = writeln!(s, "  {:.1} ms at {:.2} s: {}", f.ms, (f.at - from).as_secs_f32(), cause(f));
        }
        s
    }

    pub fn csv(&self) -> String {
        let mut s = String::from("series,seconds,ms,ran,waited,shaders,shader_ms,blocked_ms,compiled,drawing_ms,card_ms\n");
        let Some(from) = self.shown.front().map(|f| f.at) else { return s };
        for f in &self.shown {
            let w = &f.work;
            let _ = writeln!(
                s,
                "shown,{:.4},{:.2},{:.2},{:.2},{},{:.2},{:.2},{},{:.2},{:.2}",
                (f.at - from).as_secs_f32(),
                f.ms,
                w.ran,
                w.waited,
                w.shaders,
                w.shader_ms,
                w.blocked_ms,
                w.compiled,
                w.drawing_ms,
                w.card_ms
            );
        }
        for (a, b) in self.made.iter().zip(self.made.iter().skip(1)) {
            let _ = writeln!(s, "made,{:.4},{:.2},,,,,,,,", b.at.saturating_duration_since(from).as_secs_f32(), millis(b.at - a.at));
            let _ = writeln!(
                s,
                "console,{:.4},{:.2},,,,,,,,",
                b.at.saturating_duration_since(from).as_secs_f32(),
                (b.console - a.console) as f32 / TICKS
            );
        }
        for (at, x) in &self.sound {
            let _ = writeln!(s, "sound,{:.4},{:.1},,,,,,,,", at.saturating_duration_since(from).as_secs_f32(), x.delay);
        }
        s
    }
}

fn push<T>(q: &mut VecDeque<T>, x: T) {
    if q.len() == KEPT {
        q.pop_front();
    }
    q.push_back(x);
}

fn cause(f: &Frame) -> String {
    let w = &f.work;
    let mut s = format!("ran {:.0} ms, waited {:.0} ms", w.ran, w.waited);
    if w.shaders > 0 {
        let _ = write!(s, ", {} shaders in {:.0} ms", w.shaders, w.shader_ms);
    }
    if w.blocked_ms > 1.0 {
        let _ = write!(s, ", {:.0} ms behind the graphics card", w.blocked_ms);
    }
    if w.compiled > 0 {
        let _ = write!(s, ", {} pieces of code recompiled", w.compiled);
    }
    s
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Panel {
    #[default]
    Off,
    Small,
    Full,
}

impl Panel {
    pub fn next(self) -> Panel {
        match self {
            Panel::Off => Panel::Small,
            Panel::Small => Panel::Full,
            Panel::Full => Panel::Off,
        }
    }
}

const GOOD: Color32 = Color32::from_rgb(0x4f, 0xc3, 0xb5);
const FAIR: Color32 = Color32::from_rgb(0xe8, 0xa3, 0x3d);
const BAD: Color32 = Color32::from_rgb(0xe0, 0x5d, 0x4f);
const TEXT: Color32 = Color32::from_rgb(0xe4, 0xe1, 0xda);
const DIM: Color32 = Color32::from_rgb(0x9a, 0x98, 0x92);

fn rate(ok: bool, fair: bool) -> Color32 {
    if ok {
        GOOD
    } else if fair {
        FAIR
    } else {
        BAD
    }
}

/// Draw the panel at the top right of `area`.
pub fn draw(p: &egui::Painter, area: egui::Rect, panel: Panel, meter: &Meter) {
    if panel == Panel::Off {
        return;
    }
    let from = Instant::now().checked_sub(SPAN).unwrap_or_else(Instant::now);
    let [shown, _, console] = meter.summaries(from);
    let speed = 100.0 * meter.speed(from);
    let sound = meter.sound.back().map(|x| x.1).unwrap_or_default();
    let full = panel == Panel::Full;
    let size = if full { vec2(330.0, 262.0) } else { vec2(330.0, 50.0) };
    let r = egui::Rect::from_min_size(pos2(area.right() - size.x - 10.0, area.top() + 10.0), size);
    p.rect_filled(r, 6.0, Color32::from_black_alpha(205));
    let label = |x: f32, y: f32, name: &str, value: String, col: Color32| {
        let at = r.left_top() + vec2(x, y);
        p.text(at, Align2::LEFT_TOP, name, FontId::proportional(10.0), DIM);
        p.text(at + vec2(0.0, 12.0), Align2::LEFT_TOP, value, FontId::monospace(16.0), col);
    };
    let low = |ms: f32| rate(ms < 1.5 * shown.median, ms < 2.5 * shown.median);
    label(12.0, 9.0, "FPS", format!("{:.0}", shown.fps), TEXT);
    label(68.0, 9.0, "1% low", format!("{:.0}", fps(shown.p99)), low(shown.p99));
    label(126.0, 9.0, "Frame", format!("{:.1} ms", shown.median), TEXT);
    label(206.0, 9.0, "Speed", format!("{speed:.0}%"), rate(speed > 98.0, speed > 90.0));
    label(262.0, 9.0, "Sound", format!("{:.0} ms", sound.delay), rate(sound.delay < 80.0, sound.delay < 160.0));
    if !full {
        return;
    }
    let graph = egui::Rect::from_min_size(r.left_top() + vec2(12.0, 58.0), vec2(306.0, 90.0));
    p.rect_filled(graph, 3.0, Color32::from_white_alpha(10));
    let top = (3.0 * shown.median).clamp(20.0, 120.0);
    let y = |ms: f32| graph.bottom() - (ms / top).min(1.0) * graph.height();
    for ms in [1000.0 / 60.0, 1000.0 / 30.0] {
        if ms < top {
            p.hline(graph.x_range(), y(ms), Stroke::new(1.0, Color32::from_white_alpha(40)));
            p.text(pos2(graph.right() - 2.0, y(ms)), Align2::RIGHT_BOTTOM, format!("{:.0}", 1000.0 / ms), FontId::proportional(9.0), DIM);
        }
    }
    let bars = 153usize;
    let start = meter.shown.len().saturating_sub(bars);
    for (i, f) in meter.shown.iter().skip(start).enumerate() {
        let x = graph.left() + 2.0 * i as f32 + 1.0;
        let col = if hitch(f.ms, shown.median) {
            BAD
        } else if f.ms > 1.25 * shown.median {
            FAIR
        } else {
            GOOD
        };
        p.vline(x, y(f.ms)..=graph.bottom(), Stroke::new(1.5, col));
    }
    let recent: Vec<&Frame> = meter.shown.iter().filter(|f| f.at >= from).collect();
    let n = recent.len().max(1) as f32;
    let sum = |f: &dyn Fn(&Work) -> f32| recent.iter().map(|x| f(&x.work)).sum::<f32>();
    let (ran, waited) = (sum(&|w| w.ran), sum(&|w| w.waited));
    let worst = recent.iter().max_by(|a, b| a.ms.total_cmp(&b.ms));
    let lines = [
        format!("0.1% low {:.0}   worst {:.0} ms   hitches {} in 10 s", fps(shown.p999), shown.worst, shown.hitches),
        format!("Game's own rate {:.0} fps, 1% low {:.0}", console.fps, fps(console.p99)),
        format!("Emulator {:.1} ms a frame, {:.0}% busy", ran / n, 100.0 * ran / (ran + waited).max(0.1)),
        format!(
            "Shaders made {:.0} in {:.0} ms   code {:.0}",
            sum(&|w| w.shaders as f32),
            sum(&|w| w.shader_ms),
            sum(&|w| w.compiled as f32)
        ),
        format!(
            "Drawing {:.1} ms, card {:.1} ms, behind it {:.1} ms",
            sum(&|w| w.drawing_ms) / n,
            sum(&|w| w.card_ms) / n,
            sum(&|w| w.blocked_ms) / n
        ),
        format!("Sound ran out {} times", sound.gaps),
    ];
    let mut y = graph.bottom() + 8.0;
    for l in lines {
        p.text(pos2(graph.left(), y), Align2::LEFT_TOP, l, FontId::monospace(11.0), TEXT);
        y += 14.0;
    }
    if let Some(f) = worst.filter(|f| hitch(f.ms, shown.median)) {
        p.text(pos2(graph.left(), y), Align2::LEFT_TOP, format!("Worst: {}", cause(f)), FontId::proportional(10.0), FAIR);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lows_come_from_the_slowest_frames() {
        let s = Summary::of((0..1000).map(|i| if i % 50 == 0 { 50.0 } else { 16.0 }));
        assert_eq!((s.median, s.p99, s.worst, s.hitches), (16.0, 50.0, 50.0, 20));
        let s = Summary::of((0..1000).map(|i| if i % 200 == 0 { 50.0 } else { 16.0 }));
        assert_eq!((s.p99, s.p999), (16.0, 50.0));
    }

    #[test]
    fn speed_is_the_consoles_time_over_real_time() {
        let (mut m, t) = (Meter::default(), Instant::now());
        for i in 0..=60u32 {
            m.made(Made { at: t + i * Duration::from_millis(20), console: i as u64 * 500_000 });
        }
        assert!((m.speed(t) - 0.5).abs() < 1e-3);
        let [_, made, console] = m.summaries(t);
        assert!((made.median - 20.0).abs() < 0.01 && (console.median - 10.0).abs() < 0.01);
    }
}
