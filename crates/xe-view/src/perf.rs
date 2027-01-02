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

use xe_gpu::host::Timings;
use xe_machine::{Load, THREADS};
use xe_probe::Track;

use crate::memory::Memory;

/// Time base ticks a millisecond.
const TICKS: f32 = 50e3;
/// The console may stand still about this long before the sound runs out.
const STALL: Duration = Duration::from_millis(25);
const GB: f32 = (1u64 << 30) as f32;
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
    /// What the threads that draw and submit and the graphics card worked. They
    /// do so beside everything else, so whichever is nearly as long as a frame
    /// holds it up.
    pub drawing_ms: f32,
    pub submitting_ms: f32,
    pub card_ms: f32,
    /// Standing still for the drives' files. Most reading goes on beside it.
    pub files_ms: f32,
    /// Pieces of program code recompiled.
    pub compiled: u32,
    /// Draws left out because their shaders were not there yet.
    pub left_out: u32,
    /// Each of the console's threads at work, if they ran side by side.
    pub threads: [f32; THREADS],
    /// All of them stopped, or waiting for others to be done with a device.
    pub stopped_ms: f32,
    pub devices_ms: f32,
    pub commands_ms: f32,
    /// The longest single command of a drive, and what they all read.
    pub longest_file_ms: f32,
    pub read_mb: f32,
    pub draws: f32,
    pub passes: f32,
    pub sent_mb: f32,
    pub damaged: u32,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Ran {
    pub took: Duration,
    pub load: Load,
    /// The part of it that ran the drives' commands, and the longest of them.
    pub files: Duration,
    pub longest_file: Duration,
    pub read_bytes: u64,
    pub compiled: u64,
    pub damaged: u64,
}

/// What works on a frame. All but the files do so side by side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Console,
    Files,
    Drawing,
    Submitting,
    Card,
}

impl Part {
    pub const ALL: [Part; 5] = [Part::Console, Part::Files, Part::Drawing, Part::Submitting, Part::Card];

    pub fn name(self) -> &'static str {
        match self {
            Part::Console => "Console",
            Part::Files => "Drive files",
            Part::Drawing => "Drawing",
            Part::Submitting => "Submitting",
            Part::Card => "Graphics card",
        }
    }
}

impl Work {
    pub fn of(&self, part: Part) -> f32 {
        match part {
            Part::Console => (self.ran - self.blocked_ms - self.files_ms).max(0.0),
            Part::Files => self.files_ms,
            Part::Drawing => self.drawing_ms,
            Part::Submitting => self.submitting_ms,
            Part::Card => self.card_ms,
        }
    }

    pub fn busiest(&self) -> Part {
        Part::ALL.into_iter().max_by(|&a, &b| self.of(a).total_cmp(&self.of(b))).unwrap()
    }

    /// The busiest of the console's threads, if that is known.
    pub fn busiest_thread(&self) -> Option<(usize, f32)> {
        self.threads.into_iter().enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).filter(|t| t.1 > 0.0)
    }

    /// What there is an average of.
    fn amounts(&mut self) -> impl Iterator<Item = &mut f32> {
        [
            &mut self.ran,
            &mut self.waited,
            &mut self.shader_ms,
            &mut self.blocked_ms,
            &mut self.drawing_ms,
            &mut self.submitting_ms,
            &mut self.card_ms,
            &mut self.files_ms,
            &mut self.stopped_ms,
            &mut self.devices_ms,
            &mut self.commands_ms,
            &mut self.read_mb,
            &mut self.draws,
            &mut self.passes,
            &mut self.sent_mb,
        ]
        .into_iter()
        .chain(&mut self.threads)
    }

    pub fn mean<'a>(frames: impl Iterator<Item = &'a Frame>) -> Work {
        let (mut n, mut mean) = (0u32, Work::default());
        for f in frames {
            n += 1;
            let mut w = f.work;
            mean.amounts().zip(w.amounts()).for_each(|(to, from)| *to += *from);
        }
        mean.amounts().for_each(|x| *x /= n.max(1) as f32);
        mean
    }
}

type Column = (&'static str, fn(&Work) -> f32);
const COLUMNS: [Column; 26] = [
    ("ran", |w| w.ran),
    ("waited", |w| w.waited),
    ("shaders", |w| w.shaders as f32),
    ("shader_ms", |w| w.shader_ms),
    ("blocked_ms", |w| w.blocked_ms),
    ("compiled", |w| w.compiled as f32),
    ("drawing_ms", |w| w.drawing_ms),
    ("card_ms", |w| w.card_ms),
    ("submitting_ms", |w| w.submitting_ms),
    ("files_ms", |w| w.files_ms),
    ("left_out", |w| w.left_out as f32),
    ("thread0_ms", |w| w.threads[0]),
    ("thread1_ms", |w| w.threads[1]),
    ("thread2_ms", |w| w.threads[2]),
    ("thread3_ms", |w| w.threads[3]),
    ("thread4_ms", |w| w.threads[4]),
    ("thread5_ms", |w| w.threads[5]),
    ("stopped_ms", |w| w.stopped_ms),
    ("devices_ms", |w| w.devices_ms),
    ("commands_ms", |w| w.commands_ms),
    ("longest_file_ms", |w| w.longest_file_ms),
    ("read_mb", |w| w.read_mb),
    ("draws", |w| w.draws),
    ("passes", |w| w.passes),
    ("sent_mb", |w| w.sent_mb),
    ("damaged", |w| w.damaged as f32),
];

/// What decides how many frames there are.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Verdict {
    /// Too few frames to tell.
    Unknown,
    /// As many as the display takes, or an even part of them.
    Steady(u32),
    /// This works for nearly all of a frame.
    Limit(Part),
    /// The console waits for the drawing, though none of the parts is busy all
    /// the time: they take turns.
    Turns,
    /// Nothing measured here. The game may want no more.
    Game,
}

impl Verdict {
    /// `speed` is the console's, or 0 if that is not known.
    pub fn of(shown: &Summary, w: &Work, speed: f32) -> Verdict {
        if shown.frames < 10 {
            return Verdict::Unknown;
        }
        let refreshes = (shown.median * 60.0 / 1000.0).round().clamp(1.0, 4.0);
        let rate = 60.0 / refreshes;
        let near = |fps: f32| (fps / rate - 1.0).abs() < 0.05;
        // A slow console can happen to make 30 pictures a second as well.
        let slow = speed > 0.0 && speed < 0.95;
        if !slow && near(fps(shown.median)) && near(shown.fps) {
            return Verdict::Steady(rate as u32);
        }
        let frame = 1000.0 / shown.fps;
        let busiest = w.busiest();
        if w.of(busiest) >= 0.9 * frame {
            Verdict::Limit(busiest)
        } else if w.blocked_ms >= 0.25 * frame {
            Verdict::Turns
        } else {
            Verdict::Game
        }
    }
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
    /// Milliseconds the sound card adds, and the longest it went without asking.
    pub card: f32,
    pub pause: f32,
    /// Sample frames the console had nothing to play for.
    pub missed: u64,
}

#[derive(Default)]
pub struct Meter {
    pub shown: VecDeque<Frame>,
    pub made: VecDeque<Made>,
    pub sound: VecDeque<(Instant, SoundState)>,
    /// When the sound ran out, and whether the console stood still just before.
    /// Otherwise it was too slow for a while.
    pub gaps: VecDeque<(Instant, bool)>,
    pub memory: Memory,
    pub code: usize,
    stalled: Option<Instant>,
    work: Work,
    last: Option<Instant>,
    seen: [u64; 10],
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
pub fn hitch(ms: f32, median: f32) -> bool {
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
        *self = Meter { timings: self.timings.take(), seen: self.seen, memory: self.memory, code: self.code, ..Default::default() };
    }

    /// The time it stood still belongs to no picture.
    pub fn resumed(&mut self) {
        self.last = None;
        self.made.clear();
    }

    pub fn ran(&mut self, s: Ran) {
        let w = &mut self.work;
        let nanos = |n: u64| n as f32 / 1e6;
        w.ran += millis(s.took);
        w.files_ms += millis(s.files);
        w.longest_file_ms = w.longest_file_ms.max(millis(s.longest_file));
        w.read_mb += s.read_bytes as f32 / 1e6;
        w.compiled += s.compiled as u32;
        w.damaged += s.damaged as u32;
        w.threads.iter_mut().zip(s.load.busy).for_each(|(to, busy)| *to += nanos(busy));
        w.stopped_ms += nanos(s.load.stopped);
        w.devices_ms += nanos(s.load.devices);
        w.commands_ms += nanos(s.load.commands);
        if s.took >= STALL {
            self.stalled = Some(Instant::now());
        }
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
        let now = Instant::now();
        let more = self.sound.back().map_or(0, |last| s.gaps.saturating_sub(last.1.gaps));
        let stood_still = self.stalled.is_some_and(|t| now - t < Duration::from_millis(100));
        (0..more).for_each(|_| push(&mut self.gaps, (now, stood_still)));
        push(&mut self.sound, (now, s));
    }

    /// A new picture is on its way to the window.
    pub fn show(&mut self) {
        let now = Instant::now();
        let mut work = std::mem::take(&mut self.work);
        if let Some(t) = &self.timings {
            let new = [
                &t.pipelines,
                &t.left_out,
                &t.draws,
                &t.passes,
                &t.sent_bytes,
                &t.pipeline_nanos,
                &t.blocked_nanos,
                &t.drawing_nanos,
                &t.submitting_nanos,
                &t.card_nanos,
            ]
            .map(|n| n.load(Relaxed));
            let since: [u64; 10] = std::array::from_fn(|i| new[i].saturating_sub(self.seen[i]));
            let [shaders, left_out, draws, passes, sent, nanos @ ..] = since;
            self.seen = new;
            (work.shaders, work.left_out) = (shaders as u32, left_out as u32);
            (work.draws, work.passes, work.sent_mb) = (draws as f32, passes as f32, sent as f32 / 1e6);
            [work.shader_ms, work.blocked_ms, work.drawing_ms, work.submitting_ms, work.card_ms] = nanos.map(|n| n as f32 / 1e6);
        }
        if let Some(last) = self.last.replace(now) {
            xe_probe::record(Track::Pictures, "Picture", last, now);
            push(&mut self.shown, Frame { at: now, ms: millis(now - last), work });
        }
    }

    /// The time between the pictures that were shown.
    pub fn summary(&self, from: Instant) -> Summary {
        Summary::of(self.shown.iter().rev().take_while(|f| f.at >= from).map(|f| f.ms))
    }

    /// The time between pictures: shown, made, and by the console's clock.
    fn summaries(&self, from: Instant) -> [Summary; 3] {
        let made: Vec<Made> = self.made.iter().filter(|m| m.at >= from).copied().collect();
        let gaps = |f: &dyn Fn(&Made, &Made) -> f32| Summary::of(made.windows(2).map(|w| f(&w[0], &w[1])));
        [self.summary(from), gaps(&|a, b| millis(b.at - a.at)), gaps(&|a, b| (b.console - a.console) as f32 / TICKS)]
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
        let gaps = self.gaps.len();
        let _ = write!(
            s,
            "speed {:.1}%, sound {:.0} ms late (99% under {:.0}, worst {:.0}), ran out {gaps} times",
            100.0 * self.speed(from),
            delays.median,
            delays.p99,
            delays.worst
        );
        if gaps > 0 {
            let still = self.gaps.iter().filter(|g| g.1).count();
            let _ = write!(s, ": {still} as the console stood still, {} as it was too slow", gaps - still);
        }
        s.push('\n');
        let card = Summary::of(self.sound.iter().map(|x| x.1.card));
        let pause = self.sound.iter().map(|x| x.1.pause).fold(0.0, f32::max);
        let _ = writeln!(
            s,
            "the sound card adds {:.0} ms (worst {:.0}), and went {pause:.0} ms without asking at most",
            card.median, card.worst
        );
        let missed = |x: Option<&(Instant, SoundState)>| x.map_or(0, |x| x.1.missed);
        let missed = missed(self.sound.back()).saturating_sub(missed(self.sound.front()));
        if missed > 0 {
            let _ = writeln!(s, "the console itself had nothing to play for {:.1} ms: late, or done with its sound", missed as f32 / 48.0);
        }
        let w = Work::mean(self.shown.iter());
        let _ = writeln!(
            s,
            "a frame: console {:.1} ms, of it {:.1} behind the drawing thread and {:.1} for the drives' files; drawing thread {:.1} ms, submitting thread {:.1} ms, graphics card {:.1} ms",
            w.ran, w.blocked_ms, w.files_ms, w.drawing_ms, w.submitting_ms, w.card_ms
        );
        if w.busiest_thread().is_some() {
            let threads = w.threads.map(|ms| format!("{ms:.1}")).join(", ");
            let _ = writeln!(
                s,
                "the console's threads: {threads} ms; graphics commands {:.1} ms; all stopped for {:.1} ms, waiting for devices {:.1} ms",
                w.commands_ms, w.stopped_ms, w.devices_ms
            );
        }
        if w.draws > 0.0 {
            let _ = writeln!(s, "to the graphics card: {:.0} draws in {:.0} passes, {:.1} MB", w.draws, w.passes, w.sent_mb);
        }
        let _ = writeln!(s, "{}", self.verdict(&all[0], &w, self.speed(from)));
        let read: f32 = self.shown.iter().map(|f| f.work.read_mb).sum();
        if read > 0.0 {
            let longest = self.shown.iter().map(|f| f.work.longest_file_ms).fold(0.0, f32::max);
            let _ = writeln!(s, "drives: {read:.1} MB read, the longest command took {longest:.1} ms");
        }
        let m = &self.memory;
        let known = [
            (m.program, format!("{:.1} GB", m.program as f32 / GB)),
            (self.code as u64, format!("recompiled code {} MB", self.code >> 20)),
            (m.card, format!("on the graphics card {:.1} GB, with {:.1} GB of textures", m.card as f32 / GB, m.textures as f32 / GB)),
        ];
        let known: Vec<String> = known.into_iter().filter(|k| k.0 > 0).map(|k| k.1).collect();
        if !known.is_empty() {
            let _ = writeln!(s, "memory: {}", known.join(", "));
        }
        let damaged: u32 = self.shown.iter().map(|f| f.work.damaged).sum();
        if damaged > 0 {
            let _ = writeln!(s, "damaged pieces of sound: {damaged}");
        }
        let (missing, shaders) = self.shown.iter().fold((0, 0), |n, f| (n.0 + f.work.left_out, n.1 + f.work.shaders));
        if shaders > 0 || missing > 0 {
            let _ = writeln!(s, "{shaders} new shaders, {missing} draws left out while theirs were built");
        }
        let mut late: Vec<&Frame> = self.shown.iter().filter(|f| hitch(f.ms, all[0].median)).collect();
        late.sort_by(|a, b| b.ms.total_cmp(&a.ms));
        for f in late.iter().take(12) {
            let at = (f.at - from).as_secs_f32();
            let _ = writeln!(s, "  {:.1} ms at {at:.2} s: {}: {}", f.ms, f.cause(all[0].median), f.details());
        }
        s
    }

    fn verdict(&self, shown: &Summary, w: &Work, speed: f32) -> String {
        match Verdict::of(shown, w, speed) {
            Verdict::Unknown => "too few frames to tell what the limit is".into(),
            Verdict::Steady(rate) => format!("holds {rate} fps; the busiest part is: {}", w.busiest().name()),
            Verdict::Limit(part) => format!("the limit is: {}", part.name()),
            Verdict::Turns => "the console and the drawing wait for each other".into(),
            Verdict::Game => "nothing measured here is the limit".into(),
        }
    }

    pub fn csv(&self) -> String {
        let mut s = format!("series,seconds,ms,{}\n", COLUMNS.map(|c| c.0).join(","));
        let none = ",".repeat(COLUMNS.len());
        let Some(from) = self.shown.front().map(|f| f.at) else { return s };
        for f in &self.shown {
            let work = COLUMNS.map(|c| ((c.1(&f.work) * 100.0).round() / 100.0).to_string()).join(",");
            let _ = writeln!(s, "shown,{:.4},{:.2},{work}", (f.at - from).as_secs_f32(), f.ms);
        }
        for (a, b) in self.made.iter().zip(self.made.iter().skip(1)) {
            let _ = writeln!(s, "made,{:.4},{:.2}{none}", b.at.saturating_duration_since(from).as_secs_f32(), millis(b.at - a.at));
            let _ = writeln!(
                s,
                "console,{:.4},{:.2}{none}",
                b.at.saturating_duration_since(from).as_secs_f32(),
                (b.console - a.console) as f32 / TICKS
            );
        }
        for (at, x) in &self.sound {
            let _ = writeln!(s, "sound,{:.4},{:.1}{none}", at.saturating_duration_since(from).as_secs_f32(), x.delay);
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

impl Frame {
    /// Why it took so much longer than the usual `median`.
    pub fn cause(&self, median: f32) -> String {
        let w = &self.work;
        let much = 0.4 * (self.ms - median);
        // These two hold up all the others, which then look busy or idle.
        if w.shader_ms >= much {
            let s = if w.shaders == 1 { "" } else { "s" };
            return format!("Waited {:.0} ms for {} new shader{s}", w.shader_ms, w.shaders);
        }
        if w.files_ms >= much {
            return format!("The drives' files took {:.0} ms", w.files_ms);
        }
        let part = w.busiest();
        let ms = w.of(part);
        if ms < 0.6 * self.ms {
            return if w.waited >= much {
                format!("The console had nothing to do for {:.0} ms", w.waited)
            } else {
                "No single part took that long".into()
            };
        }
        match part {
            Part::Console if w.compiled >= 100 => format!("Console took {ms:.0} ms, {} new pieces of code", w.compiled),
            Part::Console if let Some((t, ms)) = w.busiest_thread().filter(|t| t.1 >= 0.6 * self.ms) => {
                format!("CPU thread {t} worked for {ms:.0} ms")
            }
            _ => format!("{} took {ms:.0} ms", part.name()),
        }
    }

    fn details(&self) -> String {
        let w = &self.work;
        let mut s = format!("ran {:.0} ms, waited {:.0} ms", w.ran, w.waited);
        let _ = write!(s, ", drew {:.0} ms, submitted {:.0} ms, card {:.0} ms", w.drawing_ms, w.submitting_ms, w.card_ms);
        if w.shaders > 0 {
            let _ = write!(s, ", {} shaders in {:.0} ms", w.shaders, w.shader_ms);
        }
        if w.blocked_ms > 1.0 {
            let _ = write!(s, ", {:.0} ms behind the graphics card", w.blocked_ms);
        }
        if w.files_ms > 1.0 {
            let _ = write!(s, ", {:.0} ms for the drives' files", w.files_ms);
        }
        if w.compiled > 0 {
            let _ = write!(s, ", {} pieces of code recompiled", w.compiled);
        }
        s
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn verdict(times: &[f32], work: Work) -> Verdict {
        Verdict::of(&Summary::of(times.iter().copied()), &work, 1.0)
    }

    #[test]
    fn a_console_that_is_too_slow_does_not_keep_step() {
        let work = Work { ran: 33.0, ..Default::default() };
        let half = Verdict::of(&Summary::of([33.3; 100].into_iter()), &work, 0.5);
        assert_eq!(half, Verdict::Limit(Part::Console));
    }

    #[test]
    fn a_pause_is_not_a_long_picture() {
        let mut m = Meter::default();
        m.show();
        m.show();
        m.resumed();
        m.show();
        assert_eq!(m.shown.len(), 1);
        m.show();
        assert_eq!(m.shown.len(), 2);
    }

    #[test]
    fn the_limit_is_what_works_for_all_of_a_frame() {
        let card = Work { ran: 12.0, card_ms: 21.0, ..Default::default() };
        assert_eq!(verdict(&[22.0; 100], card), Verdict::Limit(Part::Card));
        // The console's time holds its waits for the others.
        let waits = Work { ran: 22.0, blocked_ms: 10.0, drawing_ms: 9.0, card_ms: 11.0, ..Default::default() };
        assert_eq!(verdict(&[22.0; 100], waits), Verdict::Turns);
        assert_eq!(verdict(&[22.0; 100], Work { ran: 8.0, ..Default::default() }), Verdict::Game);
        assert_eq!(verdict(&[22.0; 5], card), Verdict::Unknown);
    }

    #[test]
    fn a_game_that_keeps_step_with_the_display_has_no_limit() {
        let busy = Work { ran: 33.0, ..Default::default() };
        assert_eq!(verdict(&[33.3; 100], busy), Verdict::Steady(30));
        assert_eq!(verdict(&[16.6; 100], busy), Verdict::Steady(60));
        let hitches: Vec<f32> = (0..100).map(|i| if i == 50 { 90.0 } else { 33.3 }).collect();
        assert_eq!(verdict(&hitches, busy), Verdict::Steady(30));
        let uneven: Vec<f32> = (0..100).map(|i| if i % 4 == 0 { 50.0 } else { 33.3 }).collect();
        assert_eq!(verdict(&uneven, Work { ran: 37.0, ..Default::default() }), Verdict::Limit(Part::Console));
    }

    #[test]
    fn a_hitch_is_put_down_to_what_the_others_waited_for() {
        let cause = |work| Frame { at: Instant::now(), ms: 50.0, work }.cause(16.0);
        let shaders = Work { ran: 48.0, blocked_ms: 30.0, shaders: 3, shader_ms: 28.0, drawing_ms: 45.0, ..Default::default() };
        assert_eq!(cause(shaders), "Waited 28 ms for 3 new shaders");
        assert_eq!(cause(Work { ran: 48.0, files_ms: 30.0, ..Default::default() }), "The drives' files took 30 ms");
        assert_eq!(cause(Work { ran: 48.0, ..Default::default() }), "Console took 48 ms");
        assert_eq!(cause(Work { ran: 5.0, waited: 45.0, ..Default::default() }), "The console had nothing to do for 45 ms");
    }

    #[test]
    fn sound_that_runs_out_tells_a_stall_from_a_slow_console() {
        let mut m = Meter::default();
        let heard = |gaps| SoundState { gaps, ..Default::default() };
        m.sound(heard(4));
        m.sound(heard(5));
        m.ran(Ran { took: Duration::from_millis(60), ..Default::default() });
        m.sound(heard(6));
        assert_eq!(m.gaps.iter().map(|g| g.1).collect::<Vec<_>>(), [false, true]);
    }

    #[test]
    fn the_file_has_a_name_for_every_number() {
        let mut m = Meter::default();
        m.show();
        m.ran(Ran { compiled: 7, load: Load { busy: [0, 0, 0, 0, 0, 2_500_000], ..Default::default() }, ..Default::default() });
        m.show();
        let csv = m.csv();
        let rows: Vec<Vec<&str>> = csv.lines().map(|l| l.split(',').collect()).collect();
        let of = |name| rows[1][rows[0].iter().position(|n| *n == name).unwrap()];
        assert_eq!((rows[1].len(), of("compiled"), of("thread5_ms")), (rows[0].len(), "7", "2.5"));
    }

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
