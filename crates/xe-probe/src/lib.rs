//! Records what each part of the emulator did in the last seconds, so that a
//! hitch can be looked at after it has happened.
//!
//! It only has names and times, nothing out of the console, so that a recording
//! can be shown to others.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How far back a recording goes.
pub const LENGTH: Duration = Duration::from_secs(10);
/// Most spans of one track to keep, if it has so many.
const MOST: usize = 1 << 18;

const THREADS: usize = 6;
const BUILDERS: usize = 8;

/// Who does something. Spans of one track follow each other or lie inside each
/// other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Track {
    Pictures,
    /// The emulator's own thread, which the others are started from.
    Console,
    /// One of the console's threads, whichever host thread runs it.
    Cpu(usize),
    Commands,
    /// What holds the console up for a drive. What goes on beside it has a track
    /// of its own for each.
    Drives,
    HardDrive,
    Disc,
    Drawing,
    Submitting,
    Card,
    Builder(usize),
}

const TRACKS: usize = 9 + THREADS + BUILDERS;

impl Track {
    pub fn all() -> impl Iterator<Item = Track> {
        use Track::*;
        [Pictures, Console]
            .into_iter()
            .chain((0..THREADS).map(Cpu))
            .chain([Drives, HardDrive, Disc, Commands, Drawing, Submitting, Card])
            .chain((0..BUILDERS).map(Builder))
    }

    fn index(self) -> usize {
        match self {
            Track::Pictures => 0,
            Track::Console => 1,
            Track::Commands => 2,
            Track::Drives => 3,
            Track::Drawing => 4,
            Track::Submitting => 5,
            Track::Card => 6,
            Track::HardDrive => 7,
            Track::Disc => 8,
            Track::Cpu(n) => 9 + n % THREADS,
            Track::Builder(n) => 9 + THREADS + n % BUILDERS,
        }
    }

    pub fn name(self) -> String {
        match self {
            Track::Pictures => "Pictures".into(),
            Track::Console => "Console".into(),
            Track::Cpu(n) => format!("CPU thread {n}"),
            Track::Commands => "Graphics commands".into(),
            Track::Drives => "Drives".into(),
            Track::HardDrive => "Hard drive, beside the console".into(),
            Track::Disc => "Disc, beside the console".into(),
            Track::Drawing => "Drawing".into(),
            Track::Submitting => "Submitting".into(),
            Track::Card => "Graphics card".into(),
            Track::Builder(n) => format!("Shader builder {n}"),
        }
    }
}

/// Something that was done, in nanoseconds since the program started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Event {
    pub what: &'static str,
    pub from: u64,
    pub to: u64,
}

static START: LazyLock<Instant> = LazyLock::new(Instant::now);
static KEPT: [Mutex<VecDeque<Event>>; TRACKS] = [const { Mutex::new(VecDeque::new()) }; TRACKS];

fn kept(track: Track) -> MutexGuard<'static, VecDeque<Event>> {
    KEPT[track.index()].lock().unwrap_or_else(PoisonError::into_inner)
}

fn since_start(t: Instant) -> u64 {
    t.saturating_duration_since(*START).as_nanos() as u64
}

/// The console's threads stop up to ten thousand times a second, only to go on.
/// Pauses this short, in nanoseconds, are left out, but nothing gets longer than
/// [`JOINED`] that way.
const PAUSE: u64 = 20_000;
const JOINED: u64 = 5_000_000;

/// Make `e` a part of what it goes on with, if there is that.
fn join(q: &mut VecDeque<Event>, e: Event) -> bool {
    // What lies in `e` came before it.
    let Some(last) = q.iter_mut().rev().take(2).find(|l| l.what == e.what) else { return false };
    let near = e.from >= last.to && e.from - last.to < PAUSE && e.to - last.from < JOINED;
    if near {
        last.to = e.to;
    }
    near
}

fn add(q: &mut VecDeque<Event>, e: Event) {
    let old = e.to.saturating_sub(LENGTH.as_nanos() as u64);
    while q.front().is_some_and(|f| f.to < old) || q.len() >= MOST {
        q.pop_front();
    }
    q.push_back(e);
}

pub fn record(track: Track, what: &'static str, from: Instant, to: Instant) {
    let e = Event { what, from: since_start(from), to: since_start(to) };
    let q = &mut kept(track);
    if !(matches!(track, Track::Console | Track::Cpu(_) | Track::Commands) && join(q, e)) {
        add(q, e);
    }
}

/// Something going on, which is noted when this is dropped.
#[must_use]
pub struct Span {
    track: Track,
    what: &'static str,
    began: Instant,
}

pub fn span(track: Track, what: &'static str) -> Span {
    Span { track, what, began: Instant::now() }
}

impl Drop for Span {
    fn drop(&mut self) {
        record(self.track, self.what, self.began, Instant::now());
    }
}

pub struct Recording {
    pub from: u64,
    pub to: u64,
    pub tracks: Vec<(Track, Vec<Event>)>,
}

impl Recording {
    /// Tracks that did nothing are left out.
    pub fn take() -> Recording {
        let to = since_start(Instant::now());
        let from = to.saturating_sub(LENGTH.as_nanos() as u64);
        let events = |t| kept(t).iter().filter(|e| e.to >= from).copied().collect::<Vec<_>>();
        let tracks = Track::all().map(|t| (t, events(t))).filter(|t| !t.1.is_empty()).collect();
        Recording { from, to, tracks }
    }

    /// In the format of Chrome's tracing, which ui.perfetto.dev opens as well.
    pub fn write(&self, mut out: impl Write) -> io::Result<()> {
        write!(out, "{{\"displayTimeUnit\":\"ms\",\"traceEvents\":[")?;
        for (n, (track, events)) in self.tracks.iter().enumerate() {
            let comma = if n > 0 { "," } else { "" };
            let name = track.name();
            write!(out, "{comma}\n{{\"ph\":\"M\",\"pid\":1,\"tid\":{n},\"name\":\"thread_name\",\"args\":{{\"name\":\"{name}\"}}}}")?;
            write!(out, ",\n{{\"ph\":\"M\",\"pid\":1,\"tid\":{n},\"name\":\"thread_sort_index\",\"args\":{{\"sort_index\":{n}}}}}")?;
            for e in events {
                let from = e.from.max(self.from);
                let [ts, dur] = [from - self.from, e.to - from].map(|t| t as f64 / 1e3);
                write!(out, ",\n{{\"ph\":\"X\",\"pid\":1,\"tid\":{n},\"ts\":{ts:.3},\"dur\":{dur:.3},\"name\":\"{}\"}}", e.what)?;
            }
        }
        writeln!(out, "\n]}}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: u64 = 1_000_000_000;

    #[test]
    fn only_the_last_seconds_are_kept() {
        let mut q = VecDeque::new();
        for n in 0..30 {
            add(&mut q, Event { what: "x", from: n * SECOND, to: n * SECOND + 1 });
        }
        assert_eq!(q.iter().map(|e| e.from / SECOND).collect::<Vec<_>>(), (19..30).collect::<Vec<_>>());
    }

    #[test]
    fn work_that_only_paused_is_one_piece() {
        let mut q = VecDeque::new();
        let mut note = |what, from, to| {
            let e = Event { what, from, to };
            if !join(&mut q, e) {
                add(&mut q, e);
            }
        };
        note("Runs", 0, 100_000);
        note("Waits", 150_000, 180_000);
        note("Runs", 105_000, 200_000);
        note("Runs", 300_000, 400_000);
        for n in 0..100 {
            note("Runs", 400_000 + n * 100_000, 499_000 + n * 100_000);
        }
        let runs: Vec<_> = q.iter().filter(|e| e.what == "Runs").map(|e| (e.from, e.to)).collect();
        assert_eq!(runs[0], (0, 200_000));
        assert!(runs[1].0 == 300_000 && runs.len() == 4 && runs.iter().all(|r| r.1 - r.0 <= JOINED));
    }

    #[test]
    fn every_track_has_a_place_of_its_own() {
        let mut places: Vec<usize> = Track::all().map(Track::index).collect();
        places.sort();
        assert_eq!(places, (0..TRACKS).collect::<Vec<_>>());
    }

    #[test]
    fn a_file_starts_at_the_start_of_the_recording() {
        let e = |from, to| Event { what: "Works", from, to };
        let r = Recording { from: 5_000, to: 20_000, tracks: vec![(Track::Cpu(3), vec![e(4_000, 6_000), e(7_500, 9_000)])] };
        let mut out = Vec::new();
        r.write(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(r#""args":{"name":"CPU thread 3"}"#));
        assert!(text.contains(r#""ts":0.000,"dur":1.000,"name":"Works""#));
        assert!(text.contains(r#""ts":2.500,"dur":1.500,"name":"Works""#));
    }
}
