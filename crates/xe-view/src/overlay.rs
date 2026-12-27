//! What [`Meter`] has measured, over the picture.

use std::time::{Duration, Instant};

use eframe::egui::{Align2, Color32, FontId, Painter, Rect, Shape, Stroke, pos2, vec2};

use crate::memory::Memory;
use crate::perf::{Frame, Meter, Panel, Part, Summary, Verdict, Work, fps, hitch};
use crate::theme::{BAD, CORNER, INK, LINE, WARN, bold, paint_text, title};

const SPAN: Duration = Duration::from_secs(10);
const HITCH: Duration = Duration::from_secs(60);
/// Numbers that change with every frame cannot be read.
const EVERY: Duration = Duration::from_millis(500);

const WIDTH: f32 = 340.0;
const PAD: f32 = 16.0;
const MARGIN: f32 = 10.0;
const ROW: f32 = 20.0;
/// Dark enough to read on over a white picture.
const GROUND: Color32 = Color32::from_rgba_premultiplied(9, 9, 9, 222);
const DIM: Color32 = Color32::from_rgb(0xB0, 0xB0, 0xB0);
const TRACK: Color32 = Color32::from_rgb(0x3A, 0x3A, 0x3A);

#[derive(Default)]
pub struct Overlay {
    figures: Option<Figures>,
}

struct Figures {
    at: Instant,
    /// Of the last second.
    fps: f32,
    shown: Summary,
    speed: f32,
    work: Work,
    left_out: u32,
    sound_delay: f32,
    gaps: usize,
    /// Most of them came as the console stood still, not as it was too slow.
    stood_still: bool,
    /// Megabytes a second from the drives, and their longest command.
    reading: f32,
    longest_file: f32,
    memory: Memory,
    verdict: Verdict,
    hitch: Option<(Frame, String)>,
}

impl Figures {
    fn new(meter: &Meter, now: Instant) -> Figures {
        let since = |d: Duration| now.checked_sub(d).unwrap_or(now);
        let from = since(SPAN);
        let shown = meter.summary(from);
        let recent = || meter.shown.iter().rev().take_while(move |f| f.at >= from);
        let sound = meter.sound.iter().rev().take_while(|s| s.0 >= from);
        let gaps = meter.gaps.iter().rev().take_while(|g| g.0 >= from);
        let of_all = gaps.clone().count();
        let seconds = recent().map(|f| f.ms).sum::<f32>() / 1e3;
        let (work, speed) = (Work::mean(recent()), meter.speed(from));
        let long = meter.shown.iter().rev().take_while(|f| f.at >= since(HITCH)).find(|f| hitch(f.ms, shown.median));
        Figures {
            at: now,
            fps: meter.summary(since(Duration::from_secs(1))).fps,
            speed,
            left_out: recent().map(|f| f.work.left_out).sum(),
            sound_delay: sound.clone().map(|s| s.1.delay).sum::<f32>() / sound.count().max(1) as f32,
            gaps: of_all,
            stood_still: 2 * gaps.filter(|g| g.1).count() > of_all,
            reading: if seconds > 0.0 { recent().map(|f| f.work.read_mb).sum::<f32>() / seconds } else { 0.0 },
            longest_file: recent().map(|f| f.work.longest_file_ms).fold(0.0, f32::max),
            memory: meter.memory,
            verdict: Verdict::of(&shown, &work, speed),
            hitch: long.map(|f| (*f, f.cause(shown.median))),
            shown,
            work,
        }
    }

    /// The verdict in a word or two, a sentence, and what it rests on.
    fn verdict(&self) -> (String, String, String, Color32) {
        let part = self.work.busiest();
        let (name, ms) = match self.work.busiest_thread() {
            Some((t, ms)) if part == Part::Console => (format!("CPU thread {t}"), ms),
            _ => (part.name().into(), self.work.of(part)),
        };
        let share = format!("{name} works {ms:.1} of the {:.1} ms", 1000.0 / self.shown.fps);
        match self.verdict {
            Verdict::Unknown => ("Measuring".into(), "Measuring".into(), "There are too few frames so far".into(), DIM),
            Verdict::Steady(rate) => (format!("Holds {rate}"), format!("Holds {rate} FPS"), share, INK),
            Verdict::Limit(part) => (part.name().into(), format!("The limit: {}", part.name().to_lowercase()), share, WARN),
            Verdict::Turns => {
                let waits = format!("The console waits {:.1} ms a frame for the drawing", self.work.blocked_ms);
                ("Taking turns".into(), "The parts wait for each other".into(), waits, WARN)
            }
            Verdict::Game => ("No limit found".into(), "Nothing here is the limit".into(), share, INK),
        }
    }
}

type Section<'a> = (f32, Box<dyn Fn(&Painter, Rect) + 'a>);

impl Overlay {
    pub fn show(&mut self, p: &Painter, area: Rect, panel: Panel, meter: &Meter) {
        if panel == Panel::Off {
            self.figures = None;
            return;
        }
        let now = Instant::now();
        let figures = self.figures.take().filter(|f| now - f.at < EVERY);
        let f = &*self.figures.insert(figures.unwrap_or_else(|| Figures::new(meter, now)));
        let area = area.shrink(MARGIN);
        if panel == Panel::Small {
            let at = Rect::from_min_size(pos2(area.right() - 330.0, area.top()), vec2(330.0, 44.0));
            p.rect_filled(at, CORNER, GROUND);
            return small(p, at.shrink2(vec2(PAD, 0.0)), f);
        }
        let mut sections: Vec<Section> = vec![
            (194.0, Box::new(|p, r| head(p, r, f, meter, now))),
            (68.0, Box::new(|p, r| limit(p, r, f))),
            (168.0, Box::new(|p, r| parts(p, r, f))),
            (64.0, Box::new(|p, r| faults(p, r, f))),
        ];
        if f.hitch.is_some() {
            sections.push((64.0, Box::new(|p, r| last_hitch(p, r, f, now))));
        }
        if f.work.busiest_thread().is_some() {
            sections.push((84.0, Box::new(|p, r| threads(p, r, &f.work))));
        }
        sections.push((124.0, Box::new(|p, r| amounts(p, r, f))));
        columns(p, area, &sections);
    }
}

/// Put the sections below each other, and what does not fit to the left.
fn columns(p: &Painter, area: Rect, sections: &[Section]) {
    let (mut right, mut rest) = (area.right(), sections);
    while !rest.is_empty() && right - WIDTH >= area.left() {
        let mut height = 0.0;
        let fits = |s: &&Section| {
            height += s.0;
            height <= area.height()
        };
        let (these, others) = rest.split_at(rest.iter().take_while(fits).count().max(1));
        let height = these.iter().map(|s| s.0).sum();
        let at = Rect::from_min_size(pos2(right - WIDTH, area.top()), vec2(WIDTH, height));
        p.rect_filled(at, CORNER, GROUND);
        let mut y = at.top();
        for (n, (height, paint)) in these.iter().enumerate() {
            if n > 0 {
                p.hline(at.x_range(), y, Stroke::new(1.0, LINE));
            }
            paint(p, Rect::from_min_size(pos2(at.left(), y), vec2(WIDTH, *height)).shrink2(vec2(PAD, 12.0)));
            y += height;
        }
        (right, rest) = (right - WIDTH - MARGIN, others);
    }
}

fn plain(size: f32) -> FontId {
    FontId::proportional(size)
}

fn row(p: &Painter, r: Rect, y: f32, name: &str, value: &str, color: Color32) {
    let y = y + ROW / 2.0;
    let left = p.text(pos2(r.left(), y), Align2::LEFT_CENTER, name, plain(13.0), DIM);
    paint_text(p, pos2(r.right(), y), Align2::RIGHT_CENTER, value, bold(13.0), color, r.right() - left.right() - 12.0);
}

fn whole(n: f32) -> String {
    if n > 0.0 { format!("{n:.0}") } else { "–".into() }
}

fn small(p: &Painter, r: Rect, f: &Figures) {
    let y = r.center().y;
    p.text(pos2(r.left(), y), Align2::LEFT_CENTER, whole(f.fps), title(26.0), INK);
    p.text(pos2(r.left() + 50.0, y + 3.0), Align2::LEFT_CENTER, "FPS", plain(13.0), DIM);
    p.text(pos2(r.left() + 94.0, y + 3.0), Align2::LEFT_CENTER, "1% low", plain(13.0), DIM);
    p.text(pos2(r.left() + 140.0, y + 3.0), Align2::LEFT_CENTER, whole(fps(f.shown.p99)), bold(13.0), INK);
    let (word, .., color) = f.verdict();
    p.text(pos2(r.right(), y + 3.0), Align2::RIGHT_CENTER, word, bold(13.0), color);
}

fn head(p: &Painter, r: Rect, f: &Figures, meter: &Meter, now: Instant) {
    let big = p.text(pos2(r.left(), r.top() + 20.0), Align2::LEFT_CENTER, whole(f.fps), title(50.0), INK);
    p.text(pos2(big.right() + 8.0, r.top() + 31.0), Align2::LEFT_CENTER, "FPS", plain(16.0), DIM);
    let right = Rect::from_min_max(pos2(r.right() - 150.0, r.top()), r.max);
    row(p, right, r.top(), "Usual frame", &format!("{:.1} ms", f.shown.median), INK);
    let slow = if f.speed > 0.0 && f.speed < 0.98 { WARN } else { INK };
    row(p, right, r.top() + ROW, "Console speed", &format!("{:.0}%", 100.0 * f.speed), slow);

    graph(p, Rect::from_min_max(pos2(r.left(), r.top() + 52.0), pos2(r.right(), r.top() + 122.0)), f, meter, now);

    let y = r.top() + 130.0;
    let longest = format!("{:.1} ms", f.shown.worst);
    for (x, align, name, value) in [
        (r.left(), Align2::LEFT_TOP, "1% low", whole(fps(f.shown.p99))),
        (r.left() + 110.0, Align2::LEFT_TOP, "0.1% low", whole(fps(f.shown.p999))),
        (r.right(), Align2::RIGHT_TOP, "Longest, 10 s", longest),
    ] {
        p.text(pos2(x, y), align, name, plain(13.0), DIM);
        p.text(pos2(x, y + 17.0), align, value, bold(16.0), INK);
    }
}

fn graph(p: &Painter, r: Rect, f: &Figures, meter: &Meter, now: Instant) {
    let (plot, top) = (r.with_max_x(r.right() - 24.0), (2.5 * f.shown.median).clamp(40.0, 120.0));
    let y = |ms: f32| plot.bottom() - (ms / top).min(1.0) * plot.height();
    for rate in [60.0, 30.0, 15.0] {
        let ms = 1000.0 / rate;
        if ms < top {
            p.hline(plot.x_range(), y(ms), Stroke::new(1.0, TRACK));
            p.text(pos2(r.right(), y(ms)), Align2::RIGHT_CENTER, rate.to_string(), plain(12.0), DIM);
        }
    }
    let x = |at: Instant| plot.right() - (now - at).as_secs_f32() / SPAN.as_secs_f32() * plot.width();
    let recent = || meter.shown.iter().rev().take_while(|f| now - f.at < SPAN);
    p.add(Shape::line(recent().map(|f| pos2(x(f.at), y(f.ms))).collect(), Stroke::new(1.5, INK)));
    for long in recent().filter(|l| hitch(l.ms, f.shown.median)) {
        p.circle_filled(pos2(x(long.at), y(long.ms)), 3.0, BAD);
    }
}

fn limit(p: &Painter, r: Rect, f: &Figures) {
    let (_, sentence, why, color) = f.verdict();
    paint_text(p, r.left_top(), Align2::LEFT_TOP, &sentence, bold(16.0), color, r.width());
    paint_text(p, r.left_top() + vec2(0.0, 25.0), Align2::LEFT_TOP, &why, plain(13.0), DIM, r.width());
}

fn parts(p: &Painter, r: Rect, f: &Figures) {
    const REFRESH: f32 = 1000.0 / 60.0;
    p.text(r.left_top(), Align2::LEFT_TOP, "Work in a frame", plain(13.0), DIM);
    p.text(r.right_top(), Align2::RIGHT_TOP, "line: 60 FPS", plain(13.0), DIM);
    let most = f.work.of(f.work.busiest()).max(1.25 * REFRESH);
    for (n, part) in Part::ALL.into_iter().enumerate() {
        let y = r.top() + 36.0 + 24.0 * n as f32;
        let ms = f.work.of(part);
        p.text(pos2(r.left(), y), Align2::LEFT_CENTER, part.name(), plain(13.0), INK);
        let track = Rect::from_min_max(pos2(r.left() + 112.0, y - 3.0), pos2(r.right() - 66.0, y + 3.0));
        p.rect_filled(track, 0.0, TRACK);
        let color = if f.verdict == Verdict::Limit(part) { WARN } else { INK };
        p.rect_filled(track.with_max_x(track.left() + track.width() * ms / most), 0.0, color);
        p.vline(track.left() + track.width() * REFRESH / most, y - 7.0..=y + 7.0, Stroke::new(2.0, DIM));
        p.text(pos2(r.right(), y), Align2::RIGHT_CENTER, format!("{ms:.1} ms"), bold(13.0), INK);
    }
}

fn faults(p: &Painter, r: Rect, f: &Figures) {
    let color = if f.left_out > 0 { WARN } else { INK };
    row(p, r, r.top(), "Left out, 10 s", &format!("{} draws without shaders", f.left_out), color);
    let why = if f.stood_still { "console stood still" } else { "console too slow" };
    let gaps = match f.gaps {
        0 => "no gaps".into(),
        1 => format!("1 gap: {why}"),
        n => format!("{n} gaps: {why}"),
    };
    let color = if f.gaps > 0 { WARN } else { INK };
    row(p, r, r.top() + ROW, "Sound", &format!("{:.0} ms late, {gaps}", f.sound_delay), color);
}

fn threads(p: &Painter, r: Rect, w: &Work) {
    const GAP: f32 = 8.0;
    p.text(r.left_top(), Align2::LEFT_TOP, "CPU threads, ms", plain(13.0), DIM);
    let commands = format!("graphics commands {:.1}", w.commands_ms);
    p.text(r.right_top(), Align2::RIGHT_TOP, commands, plain(13.0), DIM);
    let width = (r.width() + GAP) / w.threads.len() as f32;
    for (n, ms) in w.threads.into_iter().enumerate() {
        let left = r.left() + width * n as f32;
        let track = Rect::from_min_size(pos2(left, r.top() + 26.0), vec2(width - GAP, 6.0));
        p.rect_filled(track, 0.0, TRACK);
        let share = (ms / (w.ran + w.waited).max(1.0)).min(1.0);
        p.rect_filled(track.with_max_x(left + track.width() * share), 0.0, INK);
        p.text(pos2(track.center().x, r.top() + 38.0), Align2::CENTER_TOP, format!("{ms:.1}"), bold(13.0), INK);
    }
}

fn amounts(p: &Painter, r: Rect, f: &Figures) {
    let size = |bytes: u64| if bytes == 0 { "–".into() } else { format!("{:.1} GB", bytes as f32 / (1u64 << 30) as f32) };
    let (w, m) = (&f.work, &f.memory);
    let rows = [
        ("Drawn in a frame", format!("{:.0} draws, {:.0} passes", w.draws, w.passes)),
        ("Sent to the card", format!("{:.1} MB a frame", w.sent_mb)),
        ("Drives", format!("{:.1} MB/s, longest command {:.1} ms", f.reading, f.longest_file)),
        ("Memory", size(m.program)),
        ("Graphics memory", format!("{}, textures {}", size(m.card), size(m.textures))),
    ];
    for (n, (name, value)) in rows.iter().enumerate() {
        row(p, r, r.top() + ROW * n as f32, name, value, INK);
    }
}

fn last_hitch(p: &Painter, r: Rect, f: &Figures, now: Instant) {
    let Some((frame, cause)) = &f.hitch else { return };
    let ago = format!("Last hitch, {} s ago", (now - frame.at).as_secs());
    row(p, r, r.top(), &ago, &format!("{:.1} ms", frame.ms), INK);
    paint_text(p, pos2(r.left(), r.top() + ROW + 10.0), Align2::LEFT_CENTER, cause, plain(13.0), INK, r.width());
}
