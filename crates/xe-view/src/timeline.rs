//! A recording of the last seconds: who worked when, and what a long picture
//! waited for.

use std::fs::File;
use std::io::{BufWriter, ErrorKind, Write};
use std::path::{Path, PathBuf};

use eframe::egui::{self, Align2, Color32, FontId, Painter, Rect, Sense, Stroke, Ui, pos2, vec2};
use xe_probe::{Event, Recording, Track};

use crate::perf::{Summary, hitch};
use crate::theme::{self, BAD, INK, LINE, MUTED, PANEL};

const LABEL: f32 = 140.0;
const ROW: f32 = 26.0;
const RULER: f32 = 22.0;
const WAIT: Color32 = Color32::from_rgb(0x4A, 0x4A, 0x4A);
const CLOSEST: f64 = 20e3;

pub struct Timeline {
    recording: Recording,
    /// The longest pictures that a player notices, longest first.
    hitches: Vec<Event>,
    median: f32,
    /// What can be seen, in nanoseconds since the recording began.
    from: f64,
    length: f64,
}

fn millis(e: &Event) -> f32 {
    (e.to - e.from) as f32 / 1e6
}

/// Whether it is a pause in the work it lies in.
fn waits(e: &Event) -> bool {
    e.what.starts_with("Waits")
}

/// How much of each of `n` columns of `width` nanoseconds was work, and how
/// much was waiting in it.
fn shares(events: &[Event], from: f64, width: f64, n: usize) -> Vec<[f32; 2]> {
    let mut all = vec![[0.0f32; 2]; n];
    for e in events {
        let [a, b] = [e.from, e.to].map(|t| (t as f64 - from) / width);
        if b <= 0.0 || a >= n as f64 {
            continue;
        }
        let (a, b) = (a.max(0.0), b.min(n as f64));
        for (i, column) in all.iter_mut().enumerate().take(b.ceil() as usize).skip(a as usize) {
            let share = (b.min(i as f64 + 1.0) - a.max(i as f64)).max(0.0) as f32;
            column[waits(e) as usize] += share;
        }
    }
    for [work, wait] in &mut all {
        // What lies in something else has been counted with that.
        (*work, *wait) = (work.min(1.0), wait.min(1.0));
        *work = (*work - *wait).max(0.0);
    }
    all
}

struct Did {
    track: Track,
    what: &'static str,
    times: usize,
    ms: f32,
    longest: f32,
}

impl Did {
    fn name(&self) -> String {
        format!("{}: {}", self.track.name(), self.what)
    }
}

fn did(tracks: &[(Track, Vec<Event>)], during: &Event) -> Vec<Did> {
    let mut all: Vec<Did> = Vec::new();
    for (track, events) in tracks.iter().filter(|t| t.0 != Track::Pictures) {
        let first = all.len();
        for e in events {
            let (from, to) = (e.from.max(during.from), e.to.min(during.to));
            if from >= to {
                continue;
            }
            let ms = (to - from) as f32 / 1e6;
            match all[first..].iter_mut().find(|d| d.what == e.what) {
                Some(d) => (d.times, d.ms, d.longest) = (d.times + 1, d.ms + ms, d.longest.max(ms)),
                None => all.push(Did { track: *track, what: e.what, times: 1, ms, longest: ms }),
            }
        }
    }
    all
}

impl Timeline {
    pub fn new(mut recording: Recording) -> Timeline {
        // From here on everything counts from the start of the recording.
        let zero = recording.from;
        for e in recording.tracks.iter_mut().flat_map(|t| &mut t.1) {
            (e.from, e.to) = (e.from.saturating_sub(zero), e.to.saturating_sub(zero));
        }
        (recording.from, recording.to) = (0, recording.to - zero);
        let pictures = recording.tracks.iter().find(|t| t.0 == Track::Pictures).map_or(&[][..], |t| &t.1);
        let median = Summary::of(pictures.iter().map(millis)).median;
        let mut hitches: Vec<Event> = pictures.iter().filter(|e| hitch(millis(e), median)).copied().collect();
        hitches.sort_by_key(|e| std::cmp::Reverse(e.to - e.from));
        let length = recording.to as f64;
        Timeline { recording, hitches, median, from: 0.0, length }
    }

    fn summary(&self) -> String {
        let whole = Event { what: "", from: 0, to: self.recording.to };
        let mut pictures = self.recording.tracks.iter().find(|t| t.0 == Track::Pictures).map_or(Vec::new(), |t| t.1.clone());
        pictures.sort_by_key(|e| std::cmp::Reverse(e.to - e.from));
        let mut out = format!(
            "{:.1} s with {} pictures. The usual one took {:.1} ms, {} were hitches.\n\
             Tracks work side by side. Waits lie inside the work of their track, and Stops inside Runs.\n\n\
             {:<36} {:>8} {:>9} {:>11} {:>12}\n",
            millis(&whole) / 1e3,
            pictures.len(),
            self.median,
            self.hitches.len(),
            "",
            "times",
            "of time",
            "a picture",
            "longest"
        );
        let all = did(&self.recording.tracks, &whole);
        for d in &all {
            let share = 100.0 * d.ms / millis(&whole);
            let usual = d.ms / pictures.len().max(1) as f32;
            out += &format!("{:<36} {:>8} {share:>8.1}% {usual:>8.2} ms {:>9.2} ms\n", d.name(), d.times, d.longest);
        }
        out += "\nThe longest pictures, and what took more of each than it usually does of as much time:\n";
        for h in pictures.iter().take(5) {
            out += &format!(
                "\n{} of {:.1} ms at {:.1} ms\n",
                if hitch(millis(h), self.median) { "Hitch" } else { "Picture" },
                millis(h),
                h.from as f32 / 1e6
            );
            let usual = |d: &Did| {
                let same = all.iter().find(|a| (a.track, a.what) == (d.track, d.what));
                same.map_or(0.0, |a| a.ms / millis(&whole) * millis(h))
            };
            let mut here = did(&self.recording.tracks, h);
            here.retain(|d| d.ms - usual(d) >= 0.5);
            here.sort_by(|a, b| (b.ms - usual(b)).total_cmp(&(a.ms - usual(a))));
            for d in here.iter().take(6) {
                out += &format!(
                    "  {:<36} {:>7.2} ms, usually {:.2}; {} times, longest {:.2} ms\n",
                    d.name(),
                    d.ms,
                    usual(d),
                    d.times,
                    d.longest
                );
            }
        }
        out
    }

    fn look_at(&mut self, from: f64, length: f64) {
        let whole = self.recording.to as f64;
        self.length = length.clamp(CLOSEST.min(whole), whole);
        self.from = from.clamp(0.0, whole - self.length);
    }

    pub fn show(&mut self, ui: &mut Ui) {
        self.head(ui);
        let height = RULER + ROW * self.recording.tracks.len() as f32;
        egui::ScrollArea::vertical().id_salt("timeline").scroll_source(egui::scroll_area::ScrollSource::SCROLL_BAR).show(ui, |ui| {
            let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click_and_drag());
            let plot = rect.with_min_x(rect.left() + LABEL);
            let per_point = self.length / plot.width() as f64;
            if r.dragged() {
                self.look_at(self.from - r.drag_delta().x as f64 * per_point, self.length);
            }
            if r.double_clicked() {
                self.look_at(0.0, f64::INFINITY);
            }
            let at = r.hover_pos().filter(|p| plot.contains(*p));
            if let Some(at) = at {
                let scroll = ui.input(|i| i.smooth_scroll_delta().y + 200.0 * i.zoom_delta().ln());
                if scroll != 0.0 {
                    let (length, share) = (self.length * (-scroll as f64 / 200.0).exp(), (at.x - plot.left()) as f64 / plot.width() as f64);
                    let length = length.clamp(CLOSEST, self.recording.to as f64);
                    self.look_at(self.from + share * (self.length - length), length);
                }
            }
            self.paint(ui.painter(), rect, plot);
            if let Some(at) = at {
                ui.painter().vline(at.x, plot.y_range(), Stroke::new(1.0, MUTED));
                self.tell(&r, at, plot);
            }
        });
    }

    fn head(&mut self, ui: &mut Ui) {
        let mut to = None;
        ui.horizontal_wrapped(|ui| {
            if ui.button("Everything").clicked() {
                to = Some((0.0, f64::INFINITY));
            }
            if self.hitches.is_empty() {
                ui.label(theme::small(format!("No hitches. The usual picture took {:.1} ms.", self.median)));
            }
            for e in self.hitches.iter().take(8) {
                let ago = (self.recording.to - e.to) as f32 / 1e9;
                let button = ui.button(format!("{:.0} ms", millis(e))).on_hover_text(format!("A hitch, {ago:.1} s before the end"));
                if button.clicked() {
                    let length = (e.to - e.from) as f64;
                    to = Some((e.from as f64 - 0.5 * length, 2.0 * length));
                }
            }
        });
        ui.label(theme::small("Scroll to look closer, drag to move. White is work and grey is waiting."));
        if let Some((from, length)) = to {
            self.look_at(from, length);
        }
    }

    fn paint(&self, p: &Painter, rect: Rect, plot: Rect) {
        let p = &p.with_clip_rect(rect.intersect(p.clip_rect()));
        let x = |t: f64| plot.left() + ((t - self.from) / self.length * plot.width() as f64) as f32;
        let every = step(self.length / 6.0);
        let mut t = (self.from / every).ceil() * every;
        while t < self.from + self.length {
            p.vline(x(t), plot.y_range(), Stroke::new(1.0, LINE));
            p.text(pos2(x(t) + 4.0, plot.top()), Align2::LEFT_TOP, time(t, every), FontId::proportional(12.0), MUTED);
            t += every;
        }
        for (n, (track, events)) in self.recording.tracks.iter().enumerate() {
            let y = rect.top() + RULER + ROW * n as f32;
            let row = Rect::from_min_max(pos2(plot.left(), y + 3.0), pos2(plot.right(), y + ROW - 3.0));
            p.hline(rect.x_range(), y, Stroke::new(1.0, PANEL));
            let label = pos2(rect.left(), row.center().y);
            theme::paint_text(p, label, Align2::LEFT_CENTER, &track.name(), FontId::proportional(13.0), INK, LABEL - 8.0);
            if *track == Track::Pictures {
                self.pictures(p, row, events, x);
                continue;
            }
            let columns = shares(events, self.from, self.length / plot.width() as f64, plot.width() as usize);
            for (i, [work, wait]) in columns.into_iter().enumerate() {
                let column = |bottom: f32, share: f32| {
                    let left = row.left() + i as f32;
                    let bottom = row.bottom() - bottom * row.height();
                    Rect::from_min_max(pos2(left, bottom - share * row.height()), pos2(left + 1.0, bottom))
                };
                if work > 0.0 {
                    p.rect_filled(column(0.0, work), 0.0, INK);
                }
                if wait > 0.0 {
                    p.rect_filled(column(work, wait), 0.0, WAIT);
                }
            }
        }
    }

    fn pictures(&self, p: &Painter, row: Rect, events: &[Event], x: impl Fn(f64) -> f32) {
        for e in events {
            let at = Rect::from_x_y_ranges(x(e.from as f64) + 0.5..=x(e.to as f64) - 0.5, row.y_range()).intersect(row);
            if at.width() <= 0.0 {
                continue;
            }
            let late = hitch(millis(e), self.median);
            p.rect_filled(at, 0.0, if late { BAD } else { WAIT });
            if at.width() > 60.0 {
                let ink = if late { theme::GROUND } else { INK };
                p.text(at.center(), Align2::CENTER_CENTER, format!("{:.1} ms", millis(e)), FontId::proportional(12.0), ink);
            }
        }
    }

    fn tell(&self, r: &egui::Response, at: egui::Pos2, plot: Rect) {
        let n = ((at.y - plot.top() - RULER) / ROW).floor();
        let Some((track, events)) = self.recording.tracks.get(n as usize).filter(|_| n >= 0.0) else { return };
        let per_point = self.length / plot.width() as f64;
        let t = self.from + (at.x - plot.left()) as f64 * per_point;
        let mut here: Vec<&Event> = events.iter().filter(|e| e.from as f64 <= t + per_point && e.to as f64 >= t - per_point).collect();
        here.sort_by_key(|e| std::cmp::Reverse(e.to - e.from));
        r.clone().on_hover_ui_at_pointer(|ui| {
            ui.label(egui::RichText::new(track.name()).font(theme::bold(13.0)));
            for e in here.iter().take(4) {
                ui.label(theme::small(format!("{}: {:.3} ms", e.what, millis(e))));
            }
            if here.is_empty() {
                ui.label(theme::small("Nothing"));
            }
            if here.len() > 4 {
                ui.label(theme::small(format!("and {} more; look closer to tell them apart", here.len() - 4)));
            }
        });
    }
}

/// Write a recording to a new file in `folder`, and its summary beside it.
pub fn save(t: &Timeline, folder: &Path, name: &str) -> Result<PathBuf, String> {
    let told = |p: &Path| {
        let p = p.display().to_string();
        move |e: std::io::Error| format!("{p}: {e}")
    };
    std::fs::create_dir_all(folder).map_err(told(folder))?;
    for n in 1.. {
        let path = folder.join(format!("{name}-{n}.json"));
        match File::create_new(&path) {
            Ok(file) => {
                let mut out = BufWriter::new(file);
                t.recording.write(&mut out).and_then(|()| out.flush()).map_err(told(&path))?;
                let summary = path.with_extension("txt");
                std::fs::write(&summary, t.summary()).map_err(told(&summary))?;
                return Ok(path);
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(told(&path)(e)),
        }
    }
    unreachable!()
}

fn step(least: f64) -> f64 {
    let ten = 10f64.powf(least.max(1.0).log10().floor());
    [1.0, 2.0, 5.0, 10.0].into_iter().map(|k| k * ten).find(|&s| s >= least).unwrap_or(10.0 * ten)
}

fn time(t: f64, every: f64) -> String {
    match every {
        s if s >= 1e8 => format!("{:.1} s", t / 1e9),
        s if s >= 1e6 => format!("{:.0} ms", t / 1e6),
        _ => format!("{:.2} ms", t / 1e6),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(what: &'static str, from: u64, to: u64) -> Event {
        Event { what, from, to }
    }

    #[test]
    fn waiting_is_taken_out_of_the_work_around_it() {
        let events = [event("Waits in a loop", 150, 250), event("Runs", 50, 300)];
        assert_eq!(shares(&events, 0.0, 100.0, 4), [[0.5, 0.0], [0.5, 0.5], [0.5, 0.5], [0.0, 0.0]]);
        assert_eq!(shares(&events, 200.0, 100.0, 1), [[0.5, 0.5]]);
    }

    #[test]
    fn the_longest_hitch_comes_first() {
        let ms = 1_000_000;
        let mut pictures: Vec<Event> = (0..50).map(|n| event("Picture", (100 + 16 * n) * ms, (116 + 16 * n) * ms)).collect();
        pictures.push(event("Picture", 900 * ms, 940 * ms));
        pictures.push(event("Picture", 940 * ms, 1000 * ms));
        let t = Timeline::new(Recording { from: 100 * ms, to: 1000 * ms, tracks: vec![(Track::Pictures, pictures)] });
        assert_eq!(t.hitches.iter().map(|e| (e.from / ms, millis(e))).collect::<Vec<_>>(), [(840, 60.0), (800, 40.0)]);
    }

    #[test]
    fn the_summary_puts_first_what_was_unlike_other_pictures() {
        let ms = 1_000_000;
        let mut pictures: Vec<Event> = (0..49).map(|n| event("Picture", 10 * n * ms, 10 * (n + 1) * ms)).collect();
        pictures.push(event("Picture", 490 * ms, 550 * ms));
        let mut runs: Vec<Event> = (0..49).map(|n| event("Runs", 10 * n * ms, (10 * n + 9) * ms)).collect();
        runs.push(event("Runs", 490 * ms, 550 * ms));
        let reads = vec![event("Reads or writes", 480 * ms, 545 * ms)];
        let tracks = vec![(Track::Pictures, pictures), (Track::Cpu(2), runs), (Track::Drives, reads)];
        let summary = Timeline::new(Recording { from: 0, to: 550 * ms, tracks }).summary();
        let hitch: Vec<&str> = summary.lines().skip_while(|l| !l.starts_with("Hitch of 60.0 ms at 490.0 ms")).collect();
        assert!(hitch[1].contains("Drives: Reads or writes") && hitch[1].contains("55.00 ms, usually 7.09"), "{summary}");
        assert!(hitch[2].contains("CPU thread 2: Runs"), "{summary}");
    }

    #[test]
    fn the_view_stays_inside_the_recording() {
        let mut t = Timeline::new(Recording { from: 0, to: 1_000_000_000, tracks: Vec::new() });
        t.look_at(9e8, 5e8);
        assert_eq!((t.from, t.length), (5e8, 5e8));
        t.look_at(-3.0, 0.0);
        assert_eq!((t.from, t.length), (0.0, CLOSEST));
    }
}
