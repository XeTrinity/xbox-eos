//! A plain encoder, so tests can make streams instead of borrowing them. It
//! follows the plan it is given rather than looking for a good one, and
//! works the MDCT out from its definition.

use std::f64::consts::PI;

use crate::bits::Codebook;
use crate::tables::{self, END, ESCAPE, NONE};
use crate::*;

/// A string of bits, first one in the top bit of the first byte.
#[derive(Debug, Clone, Default)]
pub struct Bits {
    pub data: Vec<u8>,
    pub len: usize,
}

impl Bits {
    fn push(&mut self, v: u32, n: usize) {
        for i in (0..n).rev() {
            if self.len.is_multiple_of(8) {
                self.data.push(0);
            }
            self.data[self.len / 8] |= ((v >> i & 1) << (7 - self.len % 8)) as u8;
            self.len += 1;
        }
    }

    fn code(&mut self, book: &Codebook, i: usize) {
        let (code, n) = book.codes[i];
        self.push(code >> (32 - n), n as usize);
    }

    fn large(&mut self, v: u32) {
        match v {
            0..0x100 => self.push(v, 9),
            0x100..0x1_0000 => self.push(0b10 << 16 | v, 18),
            _ => {
                self.push(0b110, 3);
                self.push(v, 24);
            }
        }
    }

    fn set(&mut self, at: usize) {
        self.data[at / 8] |= 0x80 >> (at % 8);
    }

    fn get(&self, at: usize) -> bool {
        self.data[at / 8] << (at % 8) & 0x80 != 0
    }
}

/// How to code a frame.
#[derive(Debug, Clone)]
pub struct Plan {
    /// Block lengths of each channel.
    pub blocks: Vec<Vec<usize>>,
    /// Which bands to code as sum and difference, repeated over the bands.
    /// None leaves the channels alone.
    pub joint: Option<Vec<bool>>,
    /// Which of the two run codebooks to use.
    pub kind: usize,
    /// Send how many coefficients are coded in groups.
    pub limited: bool,
    /// Scale factor unit in decibels, 1 to 4.
    pub scale_step: i32,
    /// Give later blocks of the frame scale factors of their own.
    pub rescale: bool,
    /// Size of the largest coefficients: more is finer.
    pub detail: f64,
    /// Bits to put in the skipped extension.
    pub fill: usize,
}

impl Plan {
    pub fn new(channels: usize) -> Self {
        Plan {
            blocks: vec![vec![FRAME]; channels],
            joint: None,
            kind: 0,
            limited: false,
            scale_step: 2,
            rescale: true,
            detail: 40.0,
            fill: 0,
        }
    }
}

/// Encode one frame per plan. Sample `n` of the input comes out of the
/// decoder as sample `n`.
pub fn frames(format: Format, input: &[Vec<f64>], plans: &[Plan]) -> Vec<Bits> {
    // Each channel's blocks in the whole stream, to know their neighbours.
    let layout: Vec<Vec<usize>> = (0..format.channels).map(|c| plans.iter().flat_map(|p| p.blocks[c].iter().copied()).collect()).collect();
    let mut index = vec![0; format.channels];
    plans
        .iter()
        .enumerate()
        .map(|(f, plan)| {
            let spectra: Vec<Vec<Vec<f64>>> = (0..format.channels)
                .map(|c| {
                    let mut at = f * FRAME + FRAME / 2;
                    plan.blocks[c]
                        .iter()
                        .map(|&n| {
                            let i = index[c];
                            index[c] += 1;
                            let before = if i == 0 { FRAME } else { layout[c][i - 1] };
                            let after = layout[c].get(i + 1).copied().unwrap_or(FRAME);
                            let x = forward(&input[c], at, n, before.min(n), after.min(n));
                            at += n;
                            x
                        })
                        .collect()
                })
                .collect();
            frame(format, plan, &spectra)
        })
        .collect()
}

/// The MDCT of the block whose middle half starts at sample `at`.
fn forward(input: &[f64], at: usize, n: usize, rise: usize, fall: usize) -> Vec<f64> {
    let ramp = |i: f64, len: usize| {
        let x = (i + 0.5) / len as f64;
        if x <= 0.0 {
            0.0
        } else if x >= 1.0 {
            1.0
        } else {
            (x * PI / 2.0).sin()
        }
    };
    let windowed: Vec<f64> = (0..2 * n)
        .map(|i| {
            let t = (at + i) as i64 - (n / 2) as i64;
            let x = usize::try_from(t).ok().and_then(|t| input.get(t)).copied().unwrap_or(0.0);
            let from_rise = i as f64 - ((n - rise) / 2) as f64;
            let from_fall = (2 * n - 1 - i) as f64 - ((n - fall) / 2) as f64;
            x * ramp(from_rise, rise) * ramp(from_fall, fall)
        })
        .collect();
    (0..n)
        .map(|k| {
            let step = PI / n as f64 * (k as f64 + 0.5);
            -windowed.iter().enumerate().map(|(i, x)| x * (step * (i as f64 + 0.5 + n as f64 / 2.0)).cos()).sum::<f64>()
        })
        .collect()
}

fn frame(format: Format, plan: &Plan, spectra: &[Vec<Vec<f64>>]) -> Bits {
    let channels = format.channels;
    let mut b = Bits::default();
    b.push(0, LENGTH_BITS);
    // The order blocks come in: the channels that are furthest behind, and
    // of those the ones whose next block has the length sent.
    let same = channels == 1 || plan.blocks[0] == plan.blocks[1];
    b.push(same as u32, 1);
    let mut order = Vec::new();
    let mut next = vec![(0, 0); channels];
    loop {
        let at = next.iter().map(|n| n.1).min().unwrap();
        if at == FRAME {
            break;
        }
        let behind: Vec<usize> = (0..channels).filter(|&c| next[c].1 == at).collect();
        let n = plan.blocks[behind[0]][next[behind[0]].0];
        let takes: Vec<usize> = behind.iter().copied().filter(|&c| plan.blocks[c][next[c].0] == n).collect();
        let last = at == FRAME - SMALLEST;
        if !same && behind.len() > 1 && !last {
            behind.iter().for_each(|c| b.push(takes.contains(c) as u32, 1));
        }
        if !last {
            match n {
                FRAME => b.push(0, 1),
                _ => b.push(0b10 | (n == SMALLEST) as u32, 2),
            }
        }
        order.push((n, takes.iter().map(|&c| (c, next[c].0)).collect::<Vec<_>>()));
        for c in takes {
            next[c] = (next[c].0 + 1, next[c].1 + n);
        }
    }
    if channels == 2 {
        b.push(0, 1);
    }
    b.push(0, 8 + 1);

    let mut scales: Vec<Option<Scale>> = vec![None; channels];
    for (n, takes) in order {
        block(&mut b, format, plan, n, &takes, spectra, &mut scales);
    }
    b.push(0, 2);
    let len = b.len;
    assert!(len < 0x7FFF, "a frame of {len} bits");
    for i in 0..LENGTH_BITS {
        if len >> (LENGTH_BITS - 1 - i) & 1 != 0 {
            b.set(i);
        }
    }
    b
}

/// Code one block. `takes` lists the channels in it and which of their
/// blocks it is.
fn block(
    b: &mut Bits,
    format: Format,
    plan: &Plan,
    n: usize,
    takes: &[(usize, usize)],
    spectra: &[Vec<Vec<f64>>],
    scales: &mut [Option<Scale>],
) {
    let edges = band_edges(n, format.rate);
    let bands = edges.len() - 1;
    match plan.fill {
        0 => b.push(0, 1),
        f @ 1..4 => b.push(0b100 | f as u32, 3),
        f => {
            b.push(0b100, 3);
            b.push(12, 4);
            b.push(f as u32 - 1, 12);
        }
    }
    (0..plan.fill).for_each(|i| b.push(i as u32 & 1, 1));
    b.push(0, 1);

    let mut joint = None;
    if format.channels == 2 {
        b.push(0, 1);
        if takes.len() == 2 {
            match &plan.joint {
                None => b.push(0b10, 2),
                Some(mask) => {
                    let mask: Vec<bool> = (0..bands).map(|i| mask[i % mask.len()]).collect();
                    let all = !mask.contains(&false);
                    b.push(all as u32, 2);
                    if !all {
                        mask.iter().for_each(|&m| b.push(m as u32, 1));
                    }
                    joint = Some(mask);
                }
            }
        }
    }

    // The step each band wants, in decibels, then as a gain and factors.
    let x: Vec<&[f64]> = takes.iter().map(|&(c, i)| &spectra[c][i][..]).collect();
    let mut gains = Vec::new();
    let mut factors = Vec::new();
    for (x, &(c, i)) in x.iter().zip(takes) {
        let carried = scales[c].as_ref().map(|s| {
            let map = band_map(&edges, n, &band_edges(s.block, format.rate), s.block);
            Scale { values: map.iter().map(|&b| s.values[b]).collect(), step: s.step, block: n }
        });
        let wanted: Vec<i32> = edges
            .windows(2)
            .map(|e| {
                let peak = x[e[0]..e[1]].iter().fold(1.0f64, |p, v| p.max(v.abs()));
                (20.0 * (peak / plan.detail).max(1.0).log10()).round() as i32
            })
            .collect();
        let gain = *wanted.iter().max().unwrap();
        let (send, scale) = match carried.clone() {
            Some(s) if !plan.rescale => (false, s),
            _ => {
                let mut v = 45 / plan.scale_step;
                let values = wanted.iter().map(|w| {
                    let to = 30 - (gain - w) / plan.scale_step;
                    v += (to - v).clamp(-60, 60);
                    v
                });
                (true, Scale { values: values.collect(), step: plan.scale_step, block: n })
            }
        };
        gains.push(gain);
        factors.push((i, carried, send, scale));
    }

    // Undo the scaling, then the transform.
    let mut q: Vec<Vec<f64>> = Vec::new();
    for ((x, gain), (.., scale)) in x.iter().zip(&gains).zip(&factors) {
        let loudest = scale.values.iter().max().unwrap();
        let mut out = vec![0.0; n];
        for (e, v) in edges.windows(2).zip(&scale.values) {
            let factor = 10f64.powf((gain - (loudest - v) * scale.step) as f64 / 20.0);
            (e[0]..e[1]).for_each(|k| out[k] = x[k] / factor);
        }
        q.push(out);
    }
    if let Some(joint) = &joint {
        for (e, &joint) in edges.windows(2).zip(joint) {
            for k in e[0]..e[1] {
                let (l, r) = (q[0][k], q[1][k]);
                (q[0][k], q[1][k]) = if joint { ((l + r) / 2.0, (r - l) / 2.0) } else { (l * 128.0 / 181.0, r * 128.0 / 181.0) };
            }
        }
    }
    let q: Vec<Vec<i32>> = q.iter().map(|q| q.iter().map(|v| v.round() as i32).collect()).collect();
    let sent: Vec<bool> = q.iter().map(|q| q.iter().any(|&v| v != 0)).collect();
    sent.iter().for_each(|&s| b.push(s as u32, 1));
    if !sent.contains(&true) {
        return;
    }

    b.push(plan.limited as u32, 1);
    let grouped: Vec<usize> =
        q.iter().map(|q| if plan.limited { q.iter().rposition(|v| v.abs() > 1).map_or(0, |p| p / 4 * 4 + 4) } else { n }).collect();
    if plan.limited {
        grouped.iter().for_each(|&g| b.push(g as u32 / 4, (n / 4).ilog2() as usize + 1));
    }

    let gain = *gains.iter().min().unwrap();
    let step = gain - 90;
    if (-31..31).contains(&step) {
        b.push(step as u32 & 63, 6);
    } else {
        let mut more = if step > 0 { step - 31 } else { -32 - step };
        b.push(if step > 0 { 31 } else { 32 }, 6);
        while more >= 31 {
            b.push(31, 5);
            more -= 31;
        }
        b.push(more as u32, 5);
    }
    if takes.len() == 2 {
        let most = gains.iter().max().unwrap() - gain;
        let bits = if most <= 1 { 0 } else { (most as u32 - 1).ilog2() as usize + 1 };
        b.push(bits as u32, 3);
        for g in &gains {
            b.push((*g != gain) as u32, 1);
            if *g != gain {
                b.push((g - gain - 1) as u32, bits);
            }
        }
    }

    for (&(c, _), (i, carried, send, scale)) in takes.iter().zip(factors) {
        if i > 0 {
            b.push(send as u32, 1);
        }
        if send {
            match carried {
                None => {
                    b.push(scale.step as u32 - 1, 2);
                    let mut last = 45 / scale.step;
                    for v in &scale.values {
                        let i = tables::SCALE.iter().position(|e| e.1 as i32 == v - last).unwrap();
                        b.code(&BOOKS.scale, i);
                        last = *v;
                    }
                }
                Some(old) => scale_changes(b, &old.values, &scale.values),
            }
            scales[c] = Some(scale);
        }
    }
    for i in 0..takes.len() {
        if sent[i] {
            coefficients(b, &q[i], grouped[i], plan);
        }
    }
}

fn scale_changes(b: &mut Bits, old: &[i32], new: &[i32]) {
    let mut at = 0;
    while at < old.len() {
        let Some(skip) = (at..old.len()).position(|i| old[i] != new[i]) else {
            b.code(&BOOKS.scale_run, tables::SCALE_RUN.iter().position(|e| e.2 == END).unwrap());
            return;
        };
        at += skip;
        let change = new[at] - old[at];
        let size = change.unsigned_abs();
        match tables::SCALE_RUN.iter().position(|e| (e.1 as usize, e.2 as u32) == (skip, size)) {
            Some(i) => b.code(&BOOKS.scale_run, i),
            None => {
                b.code(&BOOKS.scale_run, tables::SCALE_RUN.iter().position(|e| e.2 == ESCAPE).unwrap());
                b.push(size, 8);
                b.push(skip as u32, 5);
            }
        }
        b.push((change > 0) as u32, 1);
        at += 1;
    }
}

fn coefficients(b: &mut Bits, q: &[i32], grouped: usize, plan: &Plan) {
    let n = q.len();
    b.push(plan.kind as u32, 1);
    let mut at = 0;
    let mut zeros = 0;
    let mut sparse = false;
    let none = |table: &[(u8, u16)]| table.iter().position(|e| e.1 == NONE).unwrap();
    while at + 3 < grouped && (plan.limited || !sparse) {
        let four = &q[at..at + 4];
        let size: Vec<u32> = four.iter().map(|v| v.unsigned_abs()).collect();
        // Four fifteens would look like NONE.
        let small = |s: &[u32]| {
            let v = s.iter().fold(0, |v, s| v << 4 | *s as u16);
            (s.iter().all(|&s| s < 16) && v != NONE).then_some(v)
        };
        match small(&size).and_then(|v| tables::FOUR.iter().position(|e| e.1 == v)) {
            Some(i) => b.code(&BOOKS.four, i),
            None => {
                b.code(&BOOKS.four, none(&tables::FOUR));
                for pair in size.chunks(2) {
                    match small(pair).and_then(|v| tables::TWO.iter().position(|e| e.1 == v)) {
                        Some(i) => b.code(&BOOKS.two, i),
                        None => {
                            b.code(&BOOKS.two, none(&tables::TWO));
                            for &s in pair {
                                let top = tables::ONE.len() as u32 - 1;
                                let i = tables::ONE.iter().position(|e| e.1 as u32 == s.min(top)).unwrap();
                                b.code(&BOOKS.one, i);
                                if s >= top {
                                    b.large(s - top);
                                }
                            }
                        }
                    }
                }
            }
        }
        for &v in four {
            if v != 0 {
                b.push((v > 0) as u32, 1);
                zeros = 0;
            } else {
                zeros += 1;
                sparse |= zeros > n / 256;
            }
        }
        at += 4;
    }
    let (table, book) = (runs(plan.kind), &BOOKS.run[plan.kind]);
    while at < n {
        let Some(run) = q[at..].iter().position(|&v| v != 0) else {
            b.code(book, table.iter().position(|e| e.2 == END).unwrap());
            return;
        };
        at += run;
        let size = q[at].unsigned_abs();
        let plain = |e: &(u8, u16, u8)| !matches!(e.2, END | ESCAPE) && (e.1 as usize, e.2 as u32) == (run, size);
        match table.iter().position(plain) {
            Some(i) => b.code(book, i),
            None => {
                b.code(book, table.iter().position(|e| e.2 == ESCAPE).unwrap());
                b.large(size);
                match run {
                    0 => b.push(0, 1),
                    1..5 => {
                        b.push(0b10, 2);
                        b.push(run as u32 - 1, 2);
                    }
                    _ => {
                        b.push(0b110, 3);
                        b.push(run as u32 - 4, n.ilog2() as usize);
                    }
                }
            }
        }
        b.push((q[at] > 0) as u32, 1);
        at += 1;
    }
}

/// Lay frames out in packets, `skip` foreign packets after each.
pub fn packets(frames: &[Bits], skip: usize) -> Vec<u8> {
    const ROOM: usize = PACKET_BITS - HEADER_BITS;
    let mut stream = Bits::default();
    let mut starts = Vec::new();
    for (i, f) in frames.iter().enumerate() {
        let start = stream.len;
        starts.push(start);
        (0..f.len).for_each(|i| stream.push(f.get(i) as u32, 1));
        let more = i + 1 < frames.len() && start / ROOM == stream.len / ROOM;
        if more {
            stream.set(stream.len - 1);
        }
    }
    stream.data.resize(stream.len.div_ceil(ROOM) * ROOM / 8, 0);
    let mut out = Vec::new();
    for (p, data) in stream.data.chunks(ROOM / 8).enumerate() {
        let here: Vec<usize> = starts.iter().filter(|&&s| s / ROOM == p).map(|s| s % ROOM).collect();
        let first = here.first().map_or(0x7FFF, |&f| f as u32);
        let skipped = if here.is_empty() { 0xFF } else { skip as u32 };
        out.extend((((here.len() as u32) << 26) | first << 11 | 1 << 8 | skipped).to_be_bytes());
        out.extend(data);
        out.extend(std::iter::repeat_n(0xEE, skip * PACKET_BYTES));
    }
    out
}
