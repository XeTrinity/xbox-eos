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

/// Time base ticks a millisecond.
const TICKS: f32 = 50e3;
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
    /// Running the drives' commands, which reads their files.
    pub files_ms: f32,
    /// Pieces of program code recompiled.
    pub compiled: u32,
    /// Draws left out because their shaders were not there yet.
    pub left_out: u32,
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

    pub fn mean<'a>(frames: impl Iterator<Item = &'a Frame>) -> Work {
        let (mut n, mut s) = (0u32, Work::default());
        for f in frames {
            let w = &f.work;
            n += 1;
            for (to, from) in [
                (&mut s.ran, w.ran),
                (&mut s.waited, w.waited),
                (&mut s.shader_ms, w.shader_ms),
                (&mut s.blocked_ms, w.blocked_ms),
                (&mut s.drawing_ms, w.drawing_ms),
                (&mut s.submitting_ms, w.submitting_ms),
                (&mut s.card_ms, w.card_ms),
                (&mut s.files_ms, w.files_ms),
            ] {
                *to += from;
            }
        }
        let k = 1.0 / n.max(1) as f32;
        Work {
            ran: k * s.ran,
            waited: k * s.waited,
            shader_ms: k * s.shader_ms,
            blocked_ms: k * s.blocked_ms,
            drawing_ms: k * s.drawing_ms,
            submitting_ms: k * s.submitting_ms,
            card_ms: k * s.card_ms,
            files_ms: k * s.files_ms,
            ..s
        }
    }
}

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
}

#[derive(Default)]
pub struct Meter {
    pub shown: VecDeque<Frame>,
    pub made: VecDeque<Made>,
    pub sound: VecDeque<(Instant, SoundState)>,
    work: Work,
    last: Option<Instant>,
    seen: [u64; 7],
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
        *self = Meter { timings: self.timings.take(), seen: self.seen, ..Default::default() };
    }

    /// The time it stood still belongs to no picture.
    pub fn resumed(&mut self) {
        self.last = None;
        self.made.clear();
    }

    /// `files` is the part of it that ran the drives' commands.
    pub fn ran(&mut self, ran: Duration, files: Duration, compiled: u64) {
        self.work.ran += millis(ran);
        self.work.files_ms += millis(files);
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
            let new =
                [&t.pipelines, &t.left_out, &t.pipeline_nanos, &t.blocked_nanos, &t.drawing_nanos, &t.submitting_nanos, &t.card_nanos]
                    .map(|n| n.load(Relaxed));
            let [shaders, left_out, nanos @ ..]: [u64; 7] = std::array::from_fn(|i| new[i].saturating_sub(self.seen[i]));
            self.seen = new;
            (work.shaders, work.left_out) = (shaders as u32, left_out as u32);
            [work.shader_ms, work.blocked_ms, work.drawing_ms, work.submitting_ms, work.card_ms] = nanos.map(|n| n as f32 / 1e6);
        }
        if let Some(last) = self.last.replace(now) {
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
        let gaps = self.sound.back().map_or(0, |b| b.1.gaps) - self.sound.front().map_or(0, |a| a.1.gaps);
        let _ = writeln!(
            s,
            "speed {:.1}%, sound {:.0} ms late (99% under {:.0}, worst {:.0}), ran out {gaps} times",
            100.0 * self.speed(from),
            delays.median,
            delays.p99,
            delays.worst
        );
        let w = Work::mean(self.shown.iter());
        let _ = writeln!(
            s,
            "a frame: console {:.1} ms, of it {:.1} behind the drawing thread and {:.1} for the drives' files; drawing thread {:.1} ms, submitting thread {:.1} ms, graphics card {:.1} ms",
            w.ran, w.blocked_ms, w.files_ms, w.drawing_ms, w.submitting_ms, w.card_ms
        );
        let _ = writeln!(s, "{}", self.verdict(&all[0], &w, self.speed(from)));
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
        let mut s = String::from(
            "series,seconds,ms,ran,waited,shaders,shader_ms,blocked_ms,compiled,drawing_ms,card_ms,submitting_ms,files_ms,left_out\n",
        );
        let none = ",".repeat(11);
        let Some(from) = self.shown.front().map(|f| f.at) else { return s };
        for f in &self.shown {
            let w = &f.work;
            let _ = writeln!(
                s,
                "shown,{:.4},{:.2},{:.2},{:.2},{},{:.2},{:.2},{},{:.2},{:.2},{:.2},{:.2},{}",
                (f.at - from).as_secs_f32(),
                f.ms,
                w.ran,
                w.waited,
                w.shaders,
                w.shader_ms,
                w.blocked_ms,
                w.compiled,
                w.drawing_ms,
                w.card_ms,
                w.submitting_ms,
                w.files_ms,
                w.left_out
            );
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
            Part::Console if w.compiled >= 100 => format!("The console took {ms:.0} ms, with {} new pieces of code", w.compiled),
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
