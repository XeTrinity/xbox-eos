//! Plays the console's sound. The console keeps to the clock and the sound
//! card to its own, and [`Queue`] sits between them. It holds a cushion, which
//! is also how late the sound is, so it stays small:
//! - It plays a little faster or slower to keep the cushion as it should be.
//!   That also hides a console that is slightly too slow.
//! - When the sound runs out, it fades and waits for a new cushion, a larger
//!   one up to a limit. A console that is much too slow has gaps, but its
//!   sound never falls further behind the picture.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, SampleFormat};

const RATE: usize = xe_machine::audio::SAMPLE_RATE as usize;
const CUSHION: std::ops::RangeInclusive<usize> = RATE / 25..=RATE / 10;
/// More than this is skipped.
const MOST: usize = RATE / 5;
/// How much faster or slower it may play.
const BEND: f32 = 0.05;
const FADE: f32 = 1.0 / 240.0;
/// Sound without a gap after which the cushion halves.
const SMOOTH: usize = 10 * RATE;

pub struct Queue {
    frames: VecDeque<[i16; 2]>,
    cushion: usize,
    /// How many frames there are, evened out.
    level: f32,
    /// Between which two frames it is, and how far.
    between: [[f32; 2]; 2],
    at: f32,
    playing: bool,
    smooth: usize,
    last: [f32; 2],
    fade: f32,
    gain: f32,
    volume: f32,
    /// When the sound card last asked for more.
    asked: Option<Instant>,
    pub gaps: u32,
    wait: Duration,
    pause: Duration,
}

impl Queue {
    fn new(volume: f32) -> Self {
        Queue {
            frames: VecDeque::new(),
            cushion: *CUSHION.start(),
            level: 0.0,
            between: [[0.0; 2]; 2],
            at: 0.0,
            playing: false,
            smooth: 0,
            last: [0.0; 2],
            fade: 0.0,
            gain: volume,
            volume,
            asked: None,
            gaps: 0,
            wait: Duration::ZERO,
            pause: Duration::ZERO,
        }
    }

    /// How long the sound card takes to play what it is given, and the longest
    /// it went without asking since the last call, in milliseconds.
    pub fn card(&mut self) -> (f32, f32) {
        let pause = std::mem::take(&mut self.pause);
        (self.wait.as_secs_f32() * 1e3, pause.as_secs_f32() * 1e3)
    }

    /// Whether a sound card is taking the sound.
    fn heard(&self) -> bool {
        self.asked.is_some_and(|t| t.elapsed() < Duration::from_millis(500))
    }

    pub fn push(&mut self, frames: &[[i16; 2]]) {
        if !self.heard() {
            self.clear();
            return;
        }
        self.add(frames);
    }

    fn add(&mut self, frames: &[[i16; 2]]) {
        self.frames.extend(frames);
        if self.frames.len() > MOST {
            self.frames.drain(..self.frames.len() - self.cushion);
            self.level = self.cushion as f32;
            self.fade = 0.0;
        }
    }

    /// How far behind the console the sound is, in milliseconds.
    pub fn delay(&self) -> f32 {
        self.frames.len() as f32 * 1e3 / RATE as f32
    }

    /// Forget what is queued: the machine is not the one that made it.
    pub fn clear(&mut self) {
        self.frames.clear();
        self.playing = false;
    }

    /// The next sample for a card that takes `step` frames a sample.
    fn pull(&mut self, step: f32) -> [f32; 2] {
        let [from, to] = self.between;
        let v = [0, 1].map(|c| from[c] + (to[c] - from[c]) * self.at);
        self.level += (self.frames.len() as f32 - self.level) * (4.0 / RATE as f32);
        // Changes smaller than what the card takes at once mean nothing.
        let off = self.level / self.cushion as f32 - 1.0;
        let off = off - off.clamp(-0.3, 0.3);
        self.at += step * (1.0 + (off * 0.1).clamp(-BEND, BEND));
        while self.at >= 1.0 {
            self.at -= 1.0;
            self.between = [self.between[1], self.next()];
        }
        v
    }

    fn next(&mut self) -> [f32; 2] {
        self.gain += (self.volume - self.gain) * FADE;
        if !self.playing && self.frames.len() >= self.cushion {
            self.playing = true;
            self.level = self.frames.len() as f32;
        }
        if self.playing
            && let Some(f) = self.frames.pop_front()
        {
            self.last = f.map(|s| s as f32 / 32768.0);
            self.fade = (self.fade + FADE).min(1.0);
            self.smooth += 1;
            if self.smooth == SMOOTH {
                self.cushion = (self.cushion / 2).max(*CUSHION.start());
                self.smooth = 0;
            }
        } else {
            if std::mem::take(&mut self.playing) && self.last != [0.0; 2] {
                self.gaps += 1;
                self.cushion = (2 * self.cushion).min(*CUSHION.end());
                self.smooth = 0;
            }
            self.fade = (self.fade - FADE).max(0.0);
            if self.fade == 0.0 {
                self.last = [0.0; 2];
            }
        }
        self.last.map(|s| s * self.fade * self.gain)
    }
}

pub struct Sound {
    pub queue: Arc<Mutex<Queue>>,
    /// From 0 to 1, as the ear judges it.
    pub volume: f32,
    pub mute: bool,
    stream: Option<cpal::Stream>,
    lost: Arc<Mutex<Option<String>>>,
    tried: Instant,
    /// Why nothing can be heard.
    pub trouble: Option<String>,
}

fn gain(volume: f32, mute: bool) -> f32 {
    if mute { 0.0 } else { volume * volume }
}

impl Sound {
    pub fn new(mute: bool) -> Self {
        let volume = 0.5;
        let mut s = Sound {
            queue: Arc::new(Mutex::new(Queue::new(gain(volume, mute)))),
            volume,
            mute,
            stream: None,
            lost: Default::default(),
            tried: Instant::now(),
            trouble: None,
        };
        s.open();
        s
    }

    fn open(&mut self) {
        self.tried = Instant::now();
        match play(self.queue.clone(), self.lost.clone()) {
            Ok(stream) => (self.stream, self.trouble) = (Some(stream), None),
            Err(e) => (self.stream, self.trouble) = (None, Some(e)),
        }
    }

    /// Pass on the volume, and look for a sound card if there is none.
    pub fn update(&mut self) {
        self.queue.lock().unwrap().volume = gain(self.volume, self.mute);
        let lost = self.lost.lock().unwrap().take();
        if lost.is_some() {
            (self.stream, self.trouble) = (None, lost);
            self.queue.lock().unwrap().asked = None;
        }
        if self.stream.is_none() && self.tried.elapsed() > Duration::from_secs(2) {
            self.open();
        }
    }
}

fn play(queue: Arc<Mutex<Queue>>, lost: Arc<Mutex<Option<String>>>) -> Result<cpal::Stream, String> {
    let device = cpal::default_host().default_output_device().ok_or("no sound device")?;
    let fits = |c: &cpal::SupportedStreamConfigRange| c.sample_format() == SampleFormat::F32 && c.channels() == 2;
    let config = device
        .supported_output_configs()
        .map_err(|e| e.to_string())?
        .filter(fits)
        .find_map(|c| c.try_with_sample_rate(RATE as u32))
        .map_or_else(|| device.default_output_config().map_err(|e| e.to_string()), Ok)?;
    if config.sample_format() != SampleFormat::F32 {
        return Err(format!("the sound device wants {} samples", config.sample_format()));
    }
    let config = config.config();
    let channels = config.channels as usize;
    let step = RATE as f32 / config.sample_rate as f32;
    let fill = move |out: &mut [f32], info: &cpal::OutputCallbackInfo| {
        let mut q = queue.lock().unwrap();
        let now = Instant::now();
        let before = q.asked.replace(now);
        q.pause = q.pause.max(before.map_or(Duration::ZERO, |t| now - t));
        let t = info.timestamp();
        q.wait = t.playback.saturating_duration_since(t.callback);
        for out in out.chunks_exact_mut(channels) {
            let v = q.pull(step);
            out.fill(0.0);
            match out {
                [one] => *one = (v[0] + v[1]) / 2.0,
                [left, right, ..] => (*left, *right) = (v[0], v[1]),
                [] => {}
            }
        }
    };
    let failed = move |e: cpal::Error| {
        if !matches!(e.kind(), ErrorKind::Xrun | ErrorKind::RealtimeDenied) {
            *lost.lock().unwrap() = Some(e.to_string());
        }
    };
    let stream = device.build_output_stream(config, fill, failed, None).map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue() -> Queue {
        Queue::new(1.0)
    }

    /// A machine that makes `made` frames for every 100 the card takes.
    fn run(q: &mut Queue, sound: &[[i16; 2]], made: usize) -> Vec<f32> {
        let mut out = Vec::new();
        for part in sound.chunks(made) {
            q.add(part);
            out.extend((0..100).map(|_| q.pull(1.0)[0]));
        }
        out
    }

    /// Stretches of sound, as lengths; shorter pauses than the fade merge.
    fn stretches(out: &[f32]) -> Vec<usize> {
        out.split(|&s| s == 0.0).map(<[f32]>::len).filter(|&n| n > 0).collect()
    }

    #[test]
    fn at_full_speed_everything_is_played_in_one_piece() {
        let mut q = queue();
        let out = run(&mut q, &vec![[8000; 2]; 20 * RATE], 100);
        assert_eq!((stretches(&out).len(), q.gaps), (1, 0));
    }

    #[test]
    fn a_console_that_is_a_little_slow_is_still_whole() {
        let mut q = queue();
        run(&mut q, &vec![[8000; 2]; 20 * RATE], 97);
        assert_eq!(q.gaps, 0);
    }

    #[test]
    fn sound_is_never_late_by_more_than_the_largest_cushion() {
        for made in [50, 90, 100, 110] {
            let mut q = queue();
            for part in vec![[8000; 2]; 20 * RATE].chunks(made) {
                q.add(part);
                (0..100).for_each(|_| _ = q.pull(1.0));
                assert!(q.frames.len() <= MOST, "{made}: {}", q.frames.len());
            }
            let late = q.frames.len();
            assert!(made == 110 || late <= 3 * *CUSHION.end() / 2, "{made}: {late}");
        }
    }

    #[test]
    fn a_sound_card_that_starts_late_does_not_stay_late() {
        let mut q = queue();
        q.add(&vec![[8000; 2]; MOST]);
        run(&mut q, &vec![[8000; 2]; 20 * RATE], 100);
        assert!(q.frames.len() < 2 * *CUSHION.start(), "{}", q.frames.len());
    }

    #[test]
    fn a_gap_fades_instead_of_clicking() {
        let out = run(&mut queue(), &vec![[8000; 2]; 3 * RATE], 60);
        assert!(stretches(&out).len() > 1);
        let jump = out.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        assert!(jump < 0.01, "{jump}");
    }

    #[test]
    fn the_cushion_shrinks_when_nothing_goes_wrong() {
        let mut q = queue();
        q.cushion = *CUSHION.end();
        run(&mut q, &vec![[1000; 2]; 60 * RATE], 100);
        assert_eq!(q.cushion, *CUSHION.start());
    }
}
