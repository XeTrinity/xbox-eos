use std::f64::consts::PI;

use crate::encode::{self, Bits, Plan};
use crate::*;

/// Two chirps with a click between them, different in each channel.
fn signal(channels: usize, len: usize) -> Vec<Vec<f64>> {
    let mut noise = 1u32;
    (0..channels)
        .map(|c| {
            (0..len)
                .map(|i| {
                    let t = i as f64 / 48_000.0;
                    noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    let hiss = (noise >> 16) as f64 / 65536.0 - 0.5;
                    let click = if i % 1500 == 700 { 9000.0 } else { 0.0 };
                    let f = 300.0 * (c + 1) as f64 + 40_000.0 * t;
                    8000.0 * (2.0 * PI * f * t).sin() + 300.0 * hiss + click
                })
                .collect()
        })
        .collect()
}

fn decode_all(format: Format, frames: &[Bits]) -> Vec<Vec<f64>> {
    let mut tail = Tail::default();
    let mut out = vec![Vec::new(); format.channels];
    for f in frames {
        let d = decode(&f.data, 0, f.len, format, &tail).unwrap();
        assert_eq!(d.unread, 1);
        tail = d.tail;
        for (out, s) in out.iter_mut().zip(&d.samples) {
            out.extend(s.iter().map(|&s| s as f64));
        }
    }
    out
}

/// Decibels between the signal and what the coding did to it, away from
/// the ends.
fn quality(a: &[f64], b: &[f64]) -> f64 {
    let range = FRAME..b.len() - FRAME;
    let power: f64 = a[range.clone()].iter().map(|a| a * a).sum();
    let error: f64 = range.map(|i| (a[i] - b[i]).powi(2)).sum();
    10.0 * (power / error).log10()
}

fn check(format: Format, plans: &[Plan], least: f64) {
    let input = signal(format.channels, plans.len() * FRAME);
    let out = decode_all(format, &encode::frames(format, &input, plans));
    for (c, (a, b)) in input.iter().zip(&out).enumerate() {
        let q = quality(a, b);
        assert!(q > least, "channel {c}: {q:.1} dB with {format:?} {:?}", plans[0]);
    }
}

fn splits() -> Vec<Vec<usize>> {
    vec![
        vec![512],
        vec![256, 256],
        vec![128, 128, 256],
        vec![256, 128, 128],
        vec![128, 256, 128],
        vec![128; 4],
    ]
}

#[test]
fn every_way_to_cut_a_frame_comes_back() {
    for rate in [24_000, 32_000, 44_100, 48_000] {
        let plans: Vec<Plan> =
            (0..12).map(|i| Plan { blocks: vec![splits()[i * 5 % 6].clone()], ..Plan::new(1) }).collect();
        check(Format { channels: 1, rate }, &plans, 30.0);
    }
}

#[test]
fn channels_can_be_cut_differently() {
    let plans: Vec<Plan> = (0..36)
        .map(|i| Plan { blocks: vec![splits()[i % 6].clone(), splits()[i / 6].clone()], ..Plan::new(2) })
        .collect();
    check(Format { channels: 2, rate: 48_000 }, &plans, 30.0);
}

#[test]
fn every_coding_choice_comes_back() {
    let base = Plan::new(2);
    let split = vec![vec![256, 128, 128]; 2];
    let choices = [
        Plan { joint: Some(vec![true]), ..base.clone() },
        Plan { joint: Some(vec![true, false, false]), ..base.clone() },
        Plan { kind: 1, ..base.clone() },
        Plan { limited: true, ..base.clone() },
        Plan { limited: true, kind: 1, joint: Some(vec![false, true]), blocks: split.clone(), ..base.clone() },
        Plan { scale_step: 1, ..base.clone() },
        Plan { scale_step: 4, ..base.clone() },
        Plan { rescale: false, blocks: split.clone(), ..base.clone() },
        Plan { fill: 3, ..base.clone() },
        Plan { fill: 77, ..base.clone() },
    ];
    for plan in choices {
        check(Format { channels: 2, rate: 48_000 }, &vec![plan; 8], 25.0);
    }
    // Coefficients too large for any codebook.
    let fine = Plan { detail: 5000.0, ..base };
    check(Format { channels: 2, rate: 48_000 }, &vec![fine; 6], 55.0);
}

#[test]
fn silence_is_silent() {
    let format = Format { channels: 2, rate: 48_000 };
    let frames = encode::frames(format, &vec![vec![0.0; 2048]; 2], &vec![Plan::new(2); 4]);
    assert!(decode_all(format, &frames).iter().flatten().all(|&s| s == 0.0));
}

#[test]
fn damaged_frames_are_refused_or_decoded() {
    let format = Format { channels: 2, rate: 48_000 };
    let input = signal(2, 4 * FRAME);
    let frames = encode::frames(format, &input, &vec![Plan::new(2); 4]);
    let mut refused = 0;
    let mut x = 7u32;
    for _ in 0..3000 {
        let mut f = frames[1].clone();
        for _ in 0..3 {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let at = (x >> 8) as usize % (f.len - LENGTH_BITS) + LENGTH_BITS;
            f.data[at / 8] ^= 0x80 >> (at % 8);
        }
        refused += decode(&f.data, 0, f.len, format, &Tail::default()).is_err() as u32;
    }
    assert!(refused > 0);
    assert!(decode(&frames[1].data, 0, 100, format, &Tail::default()).is_err());
    assert!(decode(&[], 0, 0, format, &Tail::default()).is_err());
}

#[test]
fn packets_say_where_frames_begin() {
    let format = Format { channels: 1, rate: 48_000 };
    let frames = encode::frames(format, &signal(1, 20 * FRAME), &vec![Plan::new(1); 20]);
    let data = encode::packets(&frames, 2);
    let head = |p: usize| Header::parse(u32::from_be_bytes(data[p * PACKET_BYTES..][..4].try_into().unwrap()));
    assert_eq!(head(0), Header { first: Some(HEADER_BITS), skip: 2 });
    let before: usize = frames.iter().map(|f| f.len).scan(0, |at, n| { *at += n; Some(*at) })
        .find(|&at| at >= PACKET_BITS - HEADER_BITS).unwrap();
    assert_eq!(head(3).first, Some(before - (PACKET_BITS - HEADER_BITS) + HEADER_BITS));
    assert_eq!(Header::parse(1 << 11 | 0x7FFF << 11 | 0xFF), Header { first: None, skip: 0 });
}

#[test]
fn the_transform_matches_its_definition() {
    for n in [128usize, 256, 512] {
        let x: Vec<f32> = (0..n).map(|k| ((k * k * 37 + 11 * k) % 2001) as f32 - 1000.0).collect();
        let mut y = x.clone();
        crate::transform::inverse(&mut y);
        for (i, &y) in y.iter().enumerate() {
            let sum: f64 = x
                .iter()
                .enumerate()
                .map(|(k, &x)| x as f64 * (PI / n as f64 * ((i + n) as f64 + 0.5) * (k as f64 + 0.5)).cos())
                .sum();
            let want = -2.0 / n as f64 * sum;
            assert!((y as f64 - want).abs() < 0.01, "{n}: sample {i} is {y}, not {want}");
        }
    }
}

#[test]
fn a_pure_tone_comes_back() {
    let format = Format { channels: 1, rate: 48_000 };
    let input: Vec<Vec<f64>> =
        vec![(0..60 * FRAME).map(|i| 9000.0 * (i as f64 * 0.03 + (i as f64 / 3e3).powi(2)).sin()).collect()];
    let frames = encode::frames(format, &input, &vec![Plan::new(1); 60]);
    for (i, f) in frames.iter().enumerate() {
        if let Err(e) = decode(&f.data, 0, f.len, format, &Tail::default()) {
            panic!("frame {i}, {} bits: {e:?}", f.len);
        }
    }
}
