//! Decoder for XMA, the Xbox 360's variant of WMA Pro. What is known of the
//! format comes from FFmpeg's `wmaprodec` and Xenia's audio code, read for
//! facts.
//!
//! A stream is a series of 2048-byte packets, each a 32-bit big-endian
//! header ([`Header`]) and a run of bits. Frames follow each other in those
//! bits without regard to packet borders. A frame begins with its length
//! and holds [`FRAME`] samples of one or two channels as one to four blocks
//! per channel: a quantised MDCT spectrum with a scale factor per band.

mod bits;
#[cfg(any(test, feature = "encode"))]
pub mod encode;
mod tables;
#[cfg(test)]
mod tests;
mod transform;

use std::sync::LazyLock;

use bits::{Codebook, Reader};
use tables::{END, ESCAPE, NONE};

/// Samples per channel in a frame.
pub const FRAME: usize = 512;
const SMALLEST: usize = 128;
/// Bits of a frame's length, which counts itself.
pub const LENGTH_BITS: usize = 15;
pub const PACKET_BYTES: usize = 2048;
pub const PACKET_BITS: usize = 8 * PACKET_BYTES;
pub const HEADER_BITS: usize = 32;

/// Why a frame could not be decoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Broken(pub &'static str);

/// The first word of a packet: 6 bits frame count, 15 bits distance to the
/// first frame, 3 bits kind, 8 bits packets to skip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// Where the first frame that begins here does, in bits from the start
    /// of the packet.
    pub first: Option<usize>,
    /// Packets of other streams between this one and the stream's next.
    pub skip: usize,
}

impl Header {
    pub fn parse(word: u32) -> Self {
        let first = HEADER_BITS + (word >> 11 & 0x7FFF) as usize;
        let skip = (word & 0xFF) as usize;
        Header {
            first: (first < PACKET_BITS).then_some(first),
            // All ones marks a packet in which no frame begins.
            skip: if skip == 0xFF { 0 } else { skip },
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub channels: usize,
    pub rate: u32,
}

/// What a frame leaves for the next one: the second half of each channel's
/// last block, and that block's length.
#[derive(Debug, Clone, PartialEq)]
pub struct Tail {
    pub samples: [[f32; FRAME / 2]; 2],
    pub block: [u16; 2],
}

xe_state::state!(Tail { samples, block });

impl Default for Tail {
    fn default() -> Self {
        Tail { samples: [[0.0; FRAME / 2]; 2], block: [FRAME as u16; 2] }
    }
}

pub struct Decoded {
    pub samples: [[i16; FRAME]; 2],
    pub tail: Tail,
    /// Bits between the last one that was understood and the one that says
    /// whether another frame follows.
    pub unread: usize,
}

struct Books {
    scale: Codebook,
    scale_run: Codebook,
    run: [Codebook; 2],
    four: Codebook,
    two: Codebook,
    one: Codebook,
}

static BOOKS: LazyLock<Books> = LazyLock::new(|| Books {
    scale: Codebook::new(tables::SCALE.iter().map(|e| e.0)),
    scale_run: Codebook::new(tables::SCALE_RUN.iter().map(|e| e.0)),
    run: [
        Codebook::new(tables::RUN_0.iter().map(|e| e.0)),
        Codebook::new(tables::RUN_1.iter().map(|e| e.0)),
    ],
    four: Codebook::new(tables::FOUR.iter().map(|e| e.0)),
    two: Codebook::new(tables::TWO.iter().map(|e| e.0)),
    one: Codebook::new(tables::ONE.iter().map(|e| e.0)),
});

/// The table of (zeros, size) for each kind of spectrum.
fn runs(kind: usize) -> &'static [(u8, u16, u8)] {
    if kind == 0 { &tables::RUN_0 } else { &tables::RUN_1 }
}

/// Where the scale factor bands of a block of `n` samples begin, and `n`.
fn band_edges(n: usize, rate: u32) -> Vec<usize> {
    let mut edges = vec![0];
    for hz in tables::BAND_EDGES {
        let e = (2 * n * hz as usize / rate as usize + 2) & !3;
        if e >= n {
            break;
        }
        if e > *edges.last().unwrap() {
            edges.push(e);
        }
    }
    edges.push(n);
    edges
}

/// For each band of a block of `n` samples, the band of a block of `from`
/// samples that covers its middle.
fn band_map(edges: &[usize], n: usize, from_edges: &[usize], from: usize) -> Vec<usize> {
    let middle = |e: &[usize]| (e[0] + e[1] - 1) * (FRAME / n) / 2;
    let covering = |m: usize| from_edges[1..].iter().position(|&e| e * (FRAME / from) >= m).unwrap();
    edges.windows(2).map(|e| covering(middle(e))).collect()
}

#[derive(Default, Clone)]
struct Scale {
    values: Vec<i32>,
    /// Decibels per unit.
    step: i32,
    block: usize,
}

struct Channel {
    /// Lengths of the blocks, first to last.
    blocks: Vec<usize>,
    next: usize,
    done: usize,
    /// The scale factors sent last in this frame.
    scale: Option<Scale>,
    /// The tail of the frame before, then this frame's blocks.
    out: [f32; FRAME + FRAME / 2],
    block: usize,
}

/// Decode the frame that takes up `len` bits of `data` from bit `start`.
pub fn decode(data: &[u8], start: usize, len: usize, format: Format, tail: &Tail) -> Result<Decoded, Broken> {
    let mut r = Reader::new(data, start, (start + len).saturating_sub(1));
    r.skip(LENGTH_BITS)?;
    let stereo = format.channels == 2;
    let mut channels: Vec<Channel> = block_lengths(&mut r, format.channels)?
        .into_iter()
        .enumerate()
        .map(|(c, blocks)| {
            let mut out = [0.0; FRAME + FRAME / 2];
            out[..FRAME / 2].copy_from_slice(&tail.samples[c]);
            Channel { blocks, next: 0, done: 0, scale: None, out, block: tail.block[c] as usize }
        })
        .collect();

    // A mix to apply to the output. No decoder is known to do it for XMA.
    if stereo && r.bit()? && r.bit()? {
        r.skip(4 * 4)?;
    }
    // Gain for listening at night, which players leave alone.
    r.skip(8)?;
    // Samples to drop at the start and end of the stream: the player's job.
    if r.bit()? {
        for _ in 0..2 {
            if r.bit()? {
                r.skip(10)?;
            }
        }
    }

    while let Some(at) = channels.iter().map(|c| c.done).min().filter(|&d| d < FRAME) {
        let n = channels.iter().find(|c| c.done == at).map(|c| c.blocks[c.next]).unwrap();
        let mut here: Vec<&mut Channel> =
            channels.iter_mut().filter(|c| c.done == at && c.blocks[c.next] == n).collect();
        block(&mut r, n, stereo, format.rate, &mut here)?;
        for c in here {
            let start = at + FRAME / 2;
            let half = n.min(c.block) / 2;
            transform::overlap(&mut c.out[start - half..start + half]);
            c.block = n;
            c.done += n;
            c.next += 1;
        }
    }

    let mut out = Decoded { samples: [[0; FRAME]; 2], tail: Tail::default(), unread: r.end - r.at };
    for (i, c) in channels.iter().enumerate() {
        for (s, v) in out.samples[i].iter_mut().zip(&c.out) {
            *s = v.round() as i16;
        }
        out.tail.samples[i].copy_from_slice(&c.out[FRAME..]);
        out.tail.block[i] = c.block as u16;
    }
    Ok(out)
}

/// Read how each channel is cut into blocks.
fn block_lengths(r: &mut Reader, channels: usize) -> Result<Vec<Vec<usize>>, Broken> {
    let mut blocks = vec![Vec::new(); channels];
    let done = |b: &Vec<usize>| b.iter().sum::<usize>();
    let same = r.bit()?;
    loop {
        let at = blocks.iter().map(done).min().unwrap();
        if at == FRAME {
            return Ok(blocks);
        }
        let behind: Vec<usize> = (0..channels).filter(|&c| done(&blocks[c]) == at).collect();
        let last = at == FRAME - SMALLEST;
        let mut takes = Vec::new();
        for &c in &behind {
            if same || behind.len() == 1 || last || r.bit()? {
                takes.push(c);
            }
        }
        let n = if last || !r.bit()? {
            if last { SMALLEST } else { FRAME }
        } else {
            FRAME >> (1 + r.bits(1)?)
        };
        if at + n > FRAME {
            return Err(Broken("blocks longer than the frame"));
        }
        for c in takes {
            blocks[c].push(n);
        }
    }
}

/// Decode a block of `n` samples of the channels that have one here into
/// their output, not yet overlapped with what comes before.
fn block(r: &mut Reader, n: usize, stereo: bool, rate: u32, channels: &mut [&mut Channel]) -> Result<(), Broken> {
    let edges = band_edges(n, rate);
    let bands = edges.len() - 1;
    if r.bit()? {
        let fill = match r.bits(2)? {
            0 => {
                let len = r.bits(4)? as usize;
                r.bits(len)? as usize + 1
            }
            n => n as usize,
        };
        r.skip(fill)?;
    }
    if r.bit()? {
        return Err(Broken("reserved bit"));
    }

    // Which bands hold the sum and difference of the channels.
    let mut joint = None;
    if stereo {
        if r.bit()? {
            return Err(Broken("unknown channel transform"));
        }
        if channels.len() == 2 {
            if !r.bit()? {
                let all = r.bit()?;
                joint = Some((0..bands).map(|_| Ok(all || r.bit()?)).collect::<Result<Vec<_>, _>>()?);
            } else if r.bit()? {
                return Err(Broken("unknown channel transform"));
            }
        }
    }

    let mut sent = [false; 2];
    for s in &mut sent[..channels.len()] {
        *s = r.bit()?;
    }
    let start = channels[0].done + FRAME / 2;
    if !sent.contains(&true) {
        channels.iter_mut().for_each(|c| c.out[start..start + n].fill(0.0));
        return Ok(());
    }

    let limited = r.bit()?;
    let mut grouped = [n; 2];
    if limited {
        for g in &mut grouped[..channels.len()] {
            *g = 4 * r.bits((n / 4).ilog2() as usize + 1)? as usize;
            if *g > n {
                return Err(Broken("more coefficients than samples"));
            }
        }
    }

    let step = ((r.bits(6)? << 26) as i32) >> 26;
    let mut gain = 90 + step;
    if step == -32 || step == 31 {
        let mut more = 0;
        loop {
            let v = r.bits(5)? as i32;
            more += v;
            if v != 31 {
                break;
            }
        }
        gain += if step == 31 { more } else { -more };
    }
    let mut gains = [gain; 2];
    if channels.len() == 2 {
        let bits = r.bits(3)? as usize;
        for g in &mut gains {
            if r.bit()? {
                *g += r.bits(bits)? as i32 + 1;
            }
        }
    }

    let scales: Vec<Scale> =
        channels.iter_mut().map(|c| scale_factors(r, c, &edges, n, rate)).collect::<Result<_, _>>()?;

    let mut spectra = [[0.0f32; FRAME]; 2];
    for i in 0..channels.len() {
        if sent[i] {
            coefficients(r, &mut spectra[i][..n], grouped[i], limited)?;
        }
    }
    if let Some(joint) = joint {
        let [left, right] = &mut spectra;
        for (e, joint) in edges.windows(2).zip(joint) {
            for (l, r) in left[e[0]..e[1]].iter_mut().zip(&mut right[e[0]..e[1]]) {
                (*l, *r) = if joint { (*l - *r, *l + *r) } else { (*l * (181.0 / 128.0), *r * (181.0 / 128.0)) };
            }
        }
    }

    for (i, c) in channels.iter_mut().enumerate() {
        let scale = &scales[i];
        let loudest = *scale.values.iter().max().unwrap();
        for (e, v) in edges.windows(2).zip(&scale.values) {
            let decibels = gains[i] - (loudest - v) * scale.step;
            let factor = 10f64.powf(decibels as f64 / 20.0) as f32;
            spectra[i][e[0]..e[1]].iter_mut().for_each(|x| *x *= factor);
        }
        transform::inverse(&mut spectra[i][..n]);
        c.out[start..start + n].copy_from_slice(&spectra[i][..n]);
    }
    Ok(())
}

/// Read or carry over the scale factors of one channel's block. A frame's
/// first set is sent whole; later ones as changes to the last set sent.
fn scale_factors(r: &mut Reader, c: &mut Channel, edges: &[usize], n: usize, rate: u32) -> Result<Scale, Broken> {
    let bands = edges.len() - 1;
    let carried = c.scale.as_ref().map(|s| {
        let map = band_map(edges, n, &band_edges(s.block, rate), s.block);
        Scale { values: map.iter().map(|&b| s.values[b]).collect(), step: s.step, block: n }
    });
    let first = c.next == 0;
    if !first && !r.bit()? {
        return Ok(carried.unwrap_or(Scale { values: vec![0; bands], step: 1, block: n }));
    }
    let scale = match carried {
        None => {
            let step = r.bits(2)? as i32 + 1;
            let mut v = 45 / step;
            let mut values = Vec::with_capacity(bands);
            for _ in 0..bands {
                v += tables::SCALE[BOOKS.scale.read(r)?].1 as i32;
                values.push(v);
            }
            Scale { values, step, block: n }
        }
        Some(mut scale) => {
            let mut band = 0;
            while band < bands {
                let (_, skip, size) = tables::SCALE_RUN[BOOKS.scale_run.read(r)?];
                let (skip, size) = match size {
                    END => break,
                    ESCAPE => {
                        let size = r.bits(8)?;
                        (r.bits(5)? as u8, size as i32)
                    }
                    _ => (skip, size as i32),
                };
                let up = r.bit()?;
                band += skip as usize;
                *scale.values.get_mut(band).ok_or(Broken("scale factors past the last band"))? +=
                    if up { size } else { -size };
                band += 1;
            }
            scale
        }
    };
    c.scale = Some(scale.clone());
    Ok(scale)
}

/// A size too large for its codebook.
fn large(r: &mut Reader) -> Result<u32, Broken> {
    for n in [8, 16, 24] {
        if !r.bit()? {
            return r.bits(n);
        }
    }
    r.bits(31)
}

/// Read a spectrum: groups of four up to `grouped`, then single
/// coefficients with runs of zeros between them. The change comes early
/// after a run of zeros, unless the length of the first part was sent.
fn coefficients(r: &mut Reader, out: &mut [f32], grouped: usize, limited: bool) -> Result<(), Broken> {
    let n = out.len();
    let kind = r.bits(1)? as usize;
    let mut at = 0;
    let mut zeros = 0;
    let mut sparse = false;
    while at + 3 < grouped && (limited || !sparse) {
        let mut sizes = [0u32; 4];
        match tables::FOUR[BOOKS.four.read(r)?].1 {
            NONE => {
                for pair in sizes.chunks_exact_mut(2) {
                    match tables::TWO[BOOKS.two.read(r)?].1 {
                        NONE => {
                            for s in pair {
                                *s = tables::ONE[BOOKS.one.read(r)?].1 as u32;
                                if *s as usize == tables::ONE.len() - 1 {
                                    *s += large(r)?;
                                }
                            }
                        }
                        v => pair.copy_from_slice(&[v as u32 >> 4, v as u32 & 15]),
                    }
                }
            }
            v => sizes = [12, 8, 4, 0].map(|s| v as u32 >> s & 15),
        }
        for s in sizes {
            if s != 0 {
                out[at] = if r.bit()? { s as f32 } else { -(s as f32) };
                zeros = 0;
            } else {
                zeros += 1;
                sparse |= zeros > n / 256;
            }
            at += 1;
        }
    }
    while at < n {
        let (_, run, size) = runs(kind)[BOOKS.run[kind].read(r)?];
        let size = match size {
            END => break,
            ESCAPE => {
                let size = large(r)?;
                if r.bit()? {
                    if !r.bit()? {
                        at += r.bits(2)? as usize + 1;
                    } else if !r.bit()? {
                        at += r.bits(n.ilog2() as usize)? as usize + 4;
                    } else {
                        return Err(Broken("unknown escape"));
                    }
                }
                size as f32
            }
            _ => size as f32,
        };
        at += run as usize;
        let up = r.bit()?;
        *out.get_mut(at).ok_or(Broken("coefficients past the end of the block"))? = if up { size } else { -size };
        at += 1;
    }
    Ok(())
}
