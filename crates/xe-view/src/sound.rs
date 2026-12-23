//! Plays the console's sound. The machine makes it at its own pace, the
//! sound card takes it at a fixed one, and [`Queue`] sits between them:
//! - Too much: the emulator waits ([`Queue::full`]), so the console never
//!   runs ahead of its sound, silence included.
//! - Too little: the sound fades out and waits until a cushion has built up
//!   again. The cushion grows with every such gap and shrinks when there are
//!   none. Waiting is free while the console is silent, so a short sound is
//!   collected and then played whole, late rather than in pieces. Nothing
//!   is stretched: sound longer than the cushion has gaps on a slow machine.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, SampleFormat};

const RATE: usize = xe_machine::audio::SAMPLE_RATE as usize;
const CUSHION: std::ops::RangeInclusive<usize> = RATE / 16..=RATE;
/// How far past the cushion the emulator may get.
const AHEAD: usize = RATE / 25;
/// Silence that marks the end of a sound.
const PAUSE: usize = RATE / 50;
const FADE: f32 = 1.0 / 240.0;
/// Sound without a gap after which the cushion halves.
const SMOOTH: usize = 10 * RATE;

pub struct Queue {
    frames: VecDeque<[i16; 2]>,
    /// Silent frames at the end of `frames`.
    quiet: usize,
    cushion: usize,
    playing: bool,
    smooth: usize,
    last: [f32; 2],
    fade: f32,
    gain: f32,
    volume: f32,
    /// When the sound card last asked for more.
    asked: Option<Instant>,
}

impl Queue {
    fn new(volume: f32) -> Self {
        Queue {
            frames: VecDeque::new(),
            quiet: 0,
            cushion: *CUSHION.start(),
            playing: false,
            smooth: 0,
            last: [0.0; 2],
            fade: 0.0,
            gain: volume,
            volume,
            asked: None,
        }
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
        for &f in frames {
            self.quiet = if f == [0; 2] { self.quiet + 1 } else { 0 };
        }
        self.frames.extend(frames);
    }

    /// Whether the emulator should wait for the sound card. None if none is
    /// taking the sound.
    pub fn full(&self) -> Option<bool> {
        self.heard().then(|| self.frames.len() > self.cushion + AHEAD)
    }

    /// Forget what is queued: the machine is not the one that made it.
    pub fn clear(&mut self) {
        self.frames.clear();
        self.quiet = 0;
        self.playing = false;
    }

    fn next(&mut self) -> [f32; 2] {
        self.gain += (self.volume - self.gain) * FADE;
        let front = self.frames.front().copied();
        let enough = self.frames.len() >= self.cushion || self.quiet >= PAUSE.min(self.frames.len()).max(1);
        if !self.playing {
            self.playing = enough;
        } else if front == Some([0; 2]) && !enough {
            // Between sounds, waiting for the cushion is not heard.
            self.playing = false;
        } else if front.is_none() {
            self.playing = false;
            if self.last != [0.0; 2] {
                self.cushion = (2 * self.cushion).min(*CUSHION.end());
                self.smooth = 0;
            }
        }
        if self.playing
            && let Some(f) = self.frames.pop_front()
        {
            self.quiet = self.quiet.min(self.frames.len());
            self.last = f.map(|s| s as f32 / 32768.0);
            self.fade = (self.fade + FADE).min(1.0);
            self.smooth += (f != [0; 2]) as usize;
            if self.smooth == SMOOTH {
                self.cushion = (self.cushion / 2).max(*CUSHION.start());
                self.smooth = 0;
            }
        } else {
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
    let (mut from, mut to, mut at) = ([0.0f32; 2], [0.0f32; 2], 0.0f32);
    let fill = move |out: &mut [f32], _: &cpal::OutputCallbackInfo| {
        let mut q = queue.lock().unwrap();
        q.asked = Some(Instant::now());
        for out in out.chunks_exact_mut(channels) {
            let v = [0, 1].map(|c| from[c] + (to[c] - from[c]) * at);
            at += step;
            while at >= 1.0 {
                at -= 1.0;
                (from, to) = (to, q.next());
            }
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
            out.extend((0..100).map(|_| q.next()[0]));
        }
        out
    }

    /// Stretches of sound, as lengths; shorter pauses than the fade merge.
    fn stretches(out: &[f32]) -> Vec<usize> {
        out.split(|&s| s == 0.0).map(<[f32]>::len).filter(|&n| n > 0).collect()
    }

    fn sounds(length: usize, count: usize) -> Vec<[i16; 2]> {
        let one = [vec![[8000; 2]; length], vec![[0; 2]; RATE]].concat();
        [vec![[0; 2]; RATE], one.repeat(count)].concat()
    }

    #[test]
    fn at_full_speed_everything_is_played_in_one_piece() {
        let out = run(&mut queue(), &sounds(RATE / 2, 3), 100);
        assert_eq!(stretches(&out), [RATE / 2; 3]);
    }

    #[test]
    fn at_half_speed_a_sound_shorter_than_the_cushion_is_still_whole() {
        let out = run(&mut queue(), &sounds(RATE / 20, 3), 50);
        assert_eq!(stretches(&out), [RATE / 20; 3]);
    }

    #[test]
    fn gaps_make_the_cushion_grow_until_a_sound_fits() {
        let out = run(&mut queue(), &sounds(RATE / 4, 6), 50);
        let s = stretches(&out);
        assert!(s.len() > 6, "{s:?}");
        assert_eq!(s[s.len() - 3..], [RATE / 4; 3], "{s:?}");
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

    #[test]
    fn the_emulator_waits_only_while_someone_listens() {
        let mut q = queue();
        q.asked = Some(Instant::now());
        q.push(&vec![[0; 2]; RATE]);
        assert_eq!(q.full(), Some(true), "silence counts too");
        q.asked = None;
        assert_eq!(q.full(), None);
        q.push(&[[1; 2]]);
        assert!(q.frames.is_empty());
    }
}
