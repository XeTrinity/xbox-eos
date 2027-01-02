//! Pixel formats: texture blocks, render target words, and the endian
//! modes memory is swapped with.

/// Byte swapping applied to memory. DRAM holds bytes in CPU (big-endian)
/// order while the GPU is little-endian.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Endian {
    None,
    B8in16,
    B8in32,
    B16in32,
    B8in64,
    B8in128,
}

impl Endian {
    pub fn new(mode: u32) -> Endian {
        match mode {
            1 => Endian::B8in16,
            2 => Endian::B8in32,
            3 => Endian::B16in32,
            4 => Endian::B8in64,
            5 => Endian::B8in128,
            _ => Endian::None,
        }
    }

    pub fn dword(self, b: [u8; 4]) -> u32 {
        let mut b = b;
        self.apply(&mut b);
        u32::from_le_bytes(b)
    }

    /// Swap in place (the operation is its own inverse).
    pub fn apply(self, b: &mut [u8]) {
        let unit = match self {
            Endian::None => return,
            Endian::B8in16 => 2,
            Endian::B8in32 => 4,
            Endian::B16in32 => {
                b.as_chunks_mut::<4>().0.iter_mut().for_each(|c| c.rotate_left(2));
                return;
            }
            Endian::B8in64 => 8,
            Endian::B8in128 => 16,
        };
        b.chunks_exact_mut(unit).for_each(|c| c.reverse());
    }

    /// Write a value to `mem`, whole dwords. A small one goes `skip` bytes in:
    /// the swap covers the whole dword it lies in.
    pub fn put(self, mem: &mut [u8], skip: usize, value: &[u8]) {
        if value.len() < 4 {
            self.apply(mem);
            mem[skip..skip + value.len()].copy_from_slice(value);
        } else {
            mem.copy_from_slice(value);
        }
        self.apply(mem);
    }
}

/// The Xenos half float: exponent 31 is an ordinary exponent, there is no
/// infinity or NaN.
pub mod half {
    /// 2 to the power of `e`. Windows has no quick `powi`.
    fn power(e: i32) -> f32 {
        f32::from_bits(((e + 127) as u32) << 23)
    }

    pub fn to_f32(v: u16) -> f32 {
        let (s, e, m) = (v >> 15, (v >> 10 & 31) as i32, (v & 0x3FF) as f32 / 1024.0);
        let mag = if e == 0 { m * power(-14) } else { (1.0 + m) * power(e - 15) };
        if s != 0 { -mag } else { mag }
    }

    pub fn from_f32(v: f32) -> u16 {
        let s = if v.is_sign_negative() { 0x8000 } else { 0 };
        let a = v.abs();
        if a.is_nan() || a < power(-25) {
            return s;
        }
        s | small(a, 10, 5, 15) as u16
    }

    /// Unsigned small float with `m` mantissa and `e` exponent bits.
    pub fn small(a: f32, m: u32, e: u32, bias: i32) -> u32 {
        let max = (1u32 << (m + e)) - 1;
        if !(a > 0.0) {
            return 0;
        }
        let exp = ((a.to_bits() >> 23) as i32 - 127).max(1 - bias);
        let unit = f64::from_bits(((exp - m as i32 + 1023) as u64) << 52);
        let scaled = (a as f64 / unit).round_ties_even();
        let steps = ((exp + bias - 1).max(0) as u64) << m;
        (steps + scaled as u64).min(max as u64) as u32
    }

    /// The 7e3 colour format: 7 mantissa bits, 3 exponent bits.
    pub fn from_7e3(v: u32) -> f32 {
        let (e, m) = ((v >> 7 & 7) as i32, (v & 0x7F) as f32 / 128.0);
        if e == 0 { m * 0.25 } else { (1.0 + m) * power(e - 3) }
    }

    /// The 20e4 depth format: 20 mantissa bits, 4 exponent bits, below 2.
    pub fn from_20e4(v: u32) -> f32 {
        let (e, m) = ((v >> 20 & 15) as i32, (v & 0xF_FFFF) as f32 / 1048576.0);
        if e == 0 { m * power(-14) } else { (1.0 + m) * power(e - 15) }
    }

    pub fn to_20e4(v: f32) -> u32 {
        small(v, 20, 4, 15) & 0xFF_FFFF
    }
}

/// Piecewise linear gamma, as the texture unit decodes it.
pub fn from_gamma(v: f32) -> f32 {
    let (scale, offset) = match v * 255.0 {
        g if g < 64.0 => (1.0, 0.0),
        g if g < 96.0 => (2.0, 64.0),
        g if g < 192.0 => (4.0, 256.0),
        _ => (8.0, 1024.0),
    };
    let l = v * 255.0 * scale - offset;
    (l + (l * scale / 1024.0).floor()) / 1023.0
}

pub fn to_gamma(v: f32) -> f32 {
    let l = v.clamp(0.0, 1.0) * 1023.0;
    let (scale, offset) = match l {
        l if l < 64.0 => (1.0, 0.0),
        l if l < 128.0 => (2.0, 64.0),
        l if l < 514.0 => (4.0, 256.0),
        _ => (8.0, 1024.0),
    };
    let l = if scale > 2.0 { l / (1.0 + scale / 1024.0) } else { l };
    ((l + offset) / scale / 255.0).min(1.0)
}

/// Texture block: texels per block and its size in memory.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    pub w: u32,
    pub h: u32,
    pub bytes: u32,
}

pub fn block(format: u8) -> Block {
    let (w, h, bytes) = match format {
        0 | 1 => (8, 1, 1),
        2 | 8 | 9 | 39 => (1, 1, 1),
        3..=5 | 10 | 15 | 24 | 27 | 30 => (1, 1, 2),
        11 | 12 => (2, 1, 4),
        18 | 51 | 58 | 59 | 60 | 61 => (4, 4, 8),
        19 | 20 | 49 | 52 | 53 => (4, 4, 16),
        21 | 26 | 29 | 32 | 34 | 37 => (1, 1, 8),
        35 | 38 => (1, 1, 16),
        _ => (1, 1, 4),
    };
    Block { w, h, bytes }
}

/// Bits per component of the normalized formats (0 for floats and formats
/// whose components have no fixed width).
pub fn widths(format: u8) -> [u32; 4] {
    match format {
        2 | 8 | 9 | 59 => [8, 0, 0, 0],
        3 => [5, 5, 5, 1],
        4 => [5, 6, 5, 0],
        5 => [5, 5, 6, 0],
        6 | 14 | 50 | 18 | 19 | 20 | 51 | 52 | 53 | 11 | 12 => [8, 8, 8, 8],
        7 | 54 => [10, 10, 10, 2],
        10 | 49 | 60 => [8, 8, 0, 0],
        15 => [4, 4, 4, 4],
        16 | 55 => [11, 11, 10, 0],
        17 | 56 => [10, 11, 11, 0],
        24 => [16, 0, 0, 0],
        25 => [16, 16, 0, 0],
        26 => [16, 16, 16, 16],
        33 => [32, 0, 0, 0],
        34 => [32, 32, 0, 0],
        35 => [32, 32, 32, 32],
        _ => [0; 4],
    }
}

/// How many components texels have. Shaders see the last one in place of each
/// that is missing, as Xenia's format tables have it.
pub fn components(format: u8) -> usize {
    match format {
        0 | 1 | 2 | 8 | 9 | 24 | 27 | 30 | 33 | 36 | 58 | 59 => 1,
        10 | 13 | 25 | 28 | 31 | 34 | 37 | 49 | 60 => 2,
        4 | 5 | 16 | 17 | 55 | 56 => 3,
        _ => 4,
    }
}

/// [`widths`] with the missing components in place.
pub fn texture_widths(format: u8) -> [u32; 4] {
    let (widths, last) = (widths(format), components(format) - 1);
    std::array::from_fn(|c| widths[c.min(last)])
}

fn un(v: u64, at: u32, n: u32) -> f32 {
    let max = (1u64 << n) - 1;
    (v >> at & max) as f32 / max as f32
}

fn rgb565(c: u16) -> [f32; 3] {
    [un(c as u64, 11, 5), un(c as u64, 5, 6), un(c as u64, 0, 5)]
}

/// The four colours of a DXT block.
fn dxt_colors(b: &[u8], four: bool) -> [[f32; 4]; 4] {
    let c0 = u16::from_le_bytes([b[0], b[1]]);
    let c1 = u16::from_le_bytes([b[2], b[3]]);
    let (p, q) = (rgb565(c0), rgb565(c1));
    let mix = |a: f32, b: f32| -> [f32; 4] { [p[0] * a + q[0] * b, p[1] * a + q[1] * b, p[2] * a + q[2] * b, 1.0] };
    let rest = if four || c0 > c1 { [mix(2.0 / 3.0, 1.0 / 3.0), mix(1.0 / 3.0, 2.0 / 3.0)] } else { [mix(0.5, 0.5), [0.0; 4]] };
    [mix(1.0, 0.0), mix(0.0, 1.0), rest[0], rest[1]]
}

/// The eight levels of an interpolated 8-bit channel block (DXT5 alpha,
/// DXN).
fn dxt_levels(b: &[u8]) -> [f32; 8] {
    let (a0, a1) = (b[0] as f32 / 255.0, b[1] as f32 / 255.0);
    std::array::from_fn(|n| match n {
        0 => a0,
        1 => a1,
        n if b[0] > b[1] => (a0 * (8 - n) as f32 + a1 * (n - 1) as f32) / 7.0,
        6 => 0.0,
        7 => 1.0,
        n => (a0 * (6 - n) as f32 + a1 * (n - 1) as f32) / 5.0,
    })
}

fn dxt_channel(b: &[u8], levels: &[f32; 8], n: usize) -> f32 {
    let idx = u64::from_le_bytes([b[2], b[3], b[4], b[5], b[6], b[7], 0, 0]);
    levels[(idx >> (3 * n) & 7) as usize]
}

fn nibble(b: &[u8], x: u32, y: u32) -> u32 {
    (b[(2 * y + x / 2) as usize] >> (4 * (x & 1)) & 15) as u32
}

/// Decode an endian-corrected block, texels by row. Unsigned formats come
/// out normalized to 0..1.
pub fn decode(format: u8, b: &[u8; 16], out: &mut [[f32; 4]; 16]) {
    let select = |n: usize| (b[b.len() - 4 + n / 4] >> (2 * (n % 4)) & 3) as usize;
    match format {
        18 | 51 => {
            let c = dxt_colors(b, false);
            *out = std::array::from_fn(|n| c[(b[4 + n / 4] >> (2 * (n % 4)) & 3) as usize]);
        }
        19 | 52 => {
            let c = dxt_colors(&b[8..], true);
            *out = std::array::from_fn(|n| {
                let [r, g, b2, _] = c[select(n)];
                [r, g, b2, nibble(b, n as u32 & 3, n as u32 >> 2) as f32 / 15.0]
            });
        }
        20 | 53 => {
            let (c, a) = (dxt_colors(&b[8..], true), dxt_levels(b));
            *out = std::array::from_fn(|n| {
                let [r, g, b2, _] = c[select(n)];
                [r, g, b2, dxt_channel(b, &a, n)]
            });
        }
        49 => {
            let (p, q) = (dxt_levels(b), dxt_levels(&b[8..]));
            *out = std::array::from_fn(|n| [dxt_channel(b, &p, n), dxt_channel(&b[8..], &q, n), 0.0, 0.0]);
        }
        59 => {
            let p = dxt_levels(b);
            *out = std::array::from_fn(|n| [dxt_channel(b, &p, n), 0.0, 0.0, 0.0]);
        }
        _ => {
            let Block { w, h, .. } = block(format);
            for n in 0..w * h {
                out[n as usize] = texel(format, b, n % w, n / w);
            }
        }
    }
}

/// One texel of the formats [`decode`] has no short cut for.
fn texel(format: u8, b: &[u8; 16], x: u32, y: u32) -> [f32; 4] {
    let lo = u64::from_le_bytes(b[..8].try_into().unwrap());
    let hi = u64::from_le_bytes(b[8..].try_into().unwrap());
    let f = |v: u64| f32::from_bits(v as u32);
    let h = |v: u64| half::to_f32(v as u16);
    match format {
        0 => [(lo >> (7 - x) & 1) as f32, 0.0, 0.0, 0.0],
        1 => [(lo >> x & 1) as f32, 0.0, 0.0, 0.0],
        2 | 8 | 9 => [un(lo, 0, 8), 0.0, 0.0, 0.0],
        3 => [un(lo, 0, 5), un(lo, 5, 5), un(lo, 10, 5), un(lo, 15, 1)],
        4 => [un(lo, 0, 5), un(lo, 5, 6), un(lo, 11, 5), 0.0],
        5 => [un(lo, 0, 5), un(lo, 5, 5), un(lo, 10, 6), 0.0],
        6 | 14 | 50 => [un(lo, 0, 8), un(lo, 8, 8), un(lo, 16, 8), un(lo, 24, 8)],
        7 | 54 => [un(lo, 0, 10), un(lo, 10, 10), un(lo, 20, 10), un(lo, 30, 2)],
        10 => [un(lo, 0, 8), un(lo, 8, 8), 0.0, 0.0],
        // Packed 4:2:2. R is Cr, G is Y, B is Cb.
        11 => [un(lo, 0, 8), un(lo, 8 + 16 * x, 8), un(lo, 16, 8), 1.0],
        12 => [un(lo, 8, 8), un(lo, 16 * x, 8), un(lo, 24, 8), 1.0],
        15 => [un(lo, 0, 4), un(lo, 4, 4), un(lo, 8, 4), un(lo, 12, 4)],
        16 | 55 => [un(lo, 0, 11), un(lo, 11, 11), un(lo, 22, 10), 0.0],
        17 | 56 => [un(lo, 0, 10), un(lo, 10, 11), un(lo, 21, 11), 0.0],
        22 => [un(lo, 8, 24), un(lo, 0, 8), 0.0, 0.0],
        23 => [half::from_20e4((lo >> 8) as u32 & 0xFF_FFFF), un(lo, 0, 8), 0.0, 0.0],
        24 => [un(lo, 0, 16), 0.0, 0.0, 0.0],
        25 => [un(lo, 0, 16), un(lo, 16, 16), 0.0, 0.0],
        26 => [un(lo, 0, 16), un(lo, 16, 16), un(lo, 32, 16), un(lo, 48, 16)],
        27 | 30 => [h(lo), 0.0, 0.0, 0.0],
        13 | 28 | 31 => [h(lo), h(lo >> 16), 0.0, 0.0],
        21 | 29 | 32 => [h(lo), h(lo >> 16), h(lo >> 32), h(lo >> 48)],
        33 => [un(lo, 0, 32), 0.0, 0.0, 0.0],
        34 => [un(lo, 0, 32), un(lo, 32, 32), 0.0, 0.0],
        35 => [un(lo, 0, 32), un(lo, 32, 32), un(hi, 0, 32), un(hi, 32, 32)],
        36 => [f(lo), 0.0, 0.0, 0.0],
        37 => [f(lo), f(lo >> 32), 0.0, 0.0],
        38 => [f(lo), f(lo >> 32), f(hi), f(hi >> 32)],
        58 => [nibble(b, x, y) as f32 / 15.0, 0.0, 0.0, 0.0],
        60 => {
            // Two 8-bit channels per endpoint, interpolated like DXT1.
            let s = b[4 + y as usize] >> (2 * x) & 3;
            let t = [0.0, 1.0, 1.0 / 3.0, 2.0 / 3.0][s as usize];
            let mix = |n: usize| (b[n] as f32 * (1.0 - t) + b[n + 2] as f32 * t) / 255.0;
            [mix(0), mix(1), 0.0, 0.0]
        }
        61 => {
            let n = nibble(b, x, y);
            std::array::from_fn(|c| (n >> c & 1) as f32)
        }
        _ => [0.0; 4],
    }
}

fn put(v: f32, n: u32) -> u64 {
    let max = ((1u64 << n) - 1) as f64;
    (v.clamp(0.0, 1.0) as f64 * max).round() as u64
}

fn put_signed(v: f32, scale: f32, n: u32) -> u64 {
    let max = ((1u64 << (n - 1)) - 1) as f32;
    let i = (v / scale * max).round().clamp(-max, max) as i64;
    i as u64 & ((1 << n) - 1)
}

/// Encode a resolved pixel in a texture format: little-endian value and
/// size in bytes. None for formats a resolve cannot produce.
pub fn encode(format: u8, v: [f32; 4]) -> Option<(u128, u32)> {
    let h = |v: f32| half::from_f32(v) as u64;
    let f = |v: f32| v.to_bits() as u64;
    let [r, g, b, a] = v;
    let (bits, bytes) = match format {
        2 | 8 | 9 => (put(r, 8), 1),
        3 => (put(r, 5) | put(g, 5) << 5 | put(b, 5) << 10 | put(a, 1) << 15, 2),
        4 => (put(r, 5) | put(g, 6) << 5 | put(b, 5) << 11, 2),
        5 => (put(r, 5) | put(g, 5) << 5 | put(b, 6) << 10, 2),
        6 | 14 | 50 => (put(r, 8) | put(g, 8) << 8 | put(b, 8) << 16 | put(a, 8) << 24, 4),
        7 | 54 => (put(r, 10) | put(g, 10) << 10 | put(b, 10) << 20 | put(a, 2) << 30, 4),
        10 => (put(r, 8) | put(g, 8) << 8, 2),
        15 => (put(r, 4) | put(g, 4) << 4 | put(b, 4) << 8 | put(a, 4) << 12, 2),
        16 | 55 => (put(r, 11) | put(g, 11) << 11 | put(b, 10) << 22, 4),
        17 | 56 => (put(r, 10) | put(g, 11) << 10 | put(b, 11) << 21, 4),
        24 => (put(r, 16), 2),
        25 => (put(r, 16) | put(g, 16) << 16, 4),
        26 => (put(r, 16) | put(g, 16) << 16 | put(b, 16) << 32 | put(a, 16) << 48, 8),
        27 | 30 => (h(r), 2),
        28 | 31 => (h(r) | h(g) << 16, 4),
        29 | 32 => (h(r) | h(g) << 16 | h(b) << 32 | h(a) << 48, 8),
        36 => (f(r), 4),
        37 => (f(r) | f(g) << 32, 8),
        38 => return Some(((f(r) | f(g) << 32) as u128 | ((f(b) | f(a) << 32) as u128) << 64, 16)),
        _ => return None,
    };
    Some((bits as u128, bytes))
}

/// Encode what a shader writes to memory or a resolve copies there, like
/// [`encode`]. `number` says what becomes of components that are not floats:
/// 0 fractions, 1 the same with a sign, 2 and 3 whole numbers without and with
/// one.
pub fn export(format: u8, number: u32, v: [f32; 4]) -> Option<(u128, u32)> {
    let encoded = encode(format, v)?;
    let widths = widths(format);
    if !(1..=3).contains(&number) || widths[0] == 0 {
        return Some(encoded);
    }
    let (mut bits, mut at) = (0, 0);
    for (v, n) in v.into_iter().zip(widths).filter(|c| c.1 != 0) {
        let max = ((1u32 << (n - 1)) - 1) as f32;
        bits |= match number {
            1 => put_signed(v, 1.0, n),
            2 => v.round().clamp(0.0, ((1u32 << n) - 1) as f32) as u64,
            _ => v.round().clamp(-max - 1.0, max) as i64 as u64 & ((1 << n) - 1),
        } << at;
        at += n;
    }
    Some((bits as u128, encoded.1))
}

/// Render target formats in embedded DRAM.
pub mod target {
    use super::*;

    /// 32-bit words per sample.
    pub fn words(format: u32) -> u32 {
        if matches!(format, 5 | 7 | 15) { 2 } else { 1 }
    }

    /// Colours outside 0..1 are clamped before blending in these formats.
    pub fn normalized(format: u32) -> bool {
        matches!(format, 0 | 1 | 2 | 10)
    }

    pub fn load(format: u32, v: u64) -> [f32; 4] {
        let fixed = |at: u32| ((v >> at) as u16 as i16 as f32 / 32767.0).max(-1.0) * 32.0;
        let h = |at: u32| half::to_f32((v >> at) as u16);
        match format {
            0 => [un(v, 0, 8), un(v, 8, 8), un(v, 16, 8), un(v, 24, 8)],
            1 => [from_gamma(un(v, 0, 8)), from_gamma(un(v, 8, 8)), from_gamma(un(v, 16, 8)), un(v, 24, 8)],
            2 | 10 => [un(v, 0, 10), un(v, 10, 10), un(v, 20, 10), un(v, 30, 2)],
            3 | 12 => {
                let f = |at: u32| half::from_7e3((v >> at) as u32 & 0x3FF);
                [f(0), f(10), f(20), un(v, 30, 2)]
            }
            4 => [fixed(0), fixed(16), 0.0, 1.0],
            5 => [fixed(0), fixed(16), fixed(32), fixed(48)],
            6 => [h(0), h(16), 0.0, 1.0],
            7 => [h(0), h(16), h(32), h(48)],
            14 => [f32::from_bits(v as u32), 0.0, 0.0, 1.0],
            15 => [f32::from_bits(v as u32), f32::from_bits((v >> 32) as u32), 0.0, 1.0],
            _ => [0.0; 4],
        }
    }

    pub fn store(format: u32, c: [f32; 4]) -> u64 {
        let [r, g, b, a] = c;
        let fixed = |v: f32| put_signed(v, 32.0, 16);
        let h = |v: f32| half::from_f32(v) as u64;
        match format {
            0 => put(r, 8) | put(g, 8) << 8 | put(b, 8) << 16 | put(a, 8) << 24,
            1 => put(to_gamma(r), 8) | put(to_gamma(g), 8) << 8 | put(to_gamma(b), 8) << 16 | put(a, 8) << 24,
            2 | 10 => put(r, 10) | put(g, 10) << 10 | put(b, 10) << 20 | put(a, 2) << 30,
            3 | 12 => {
                let f = |v: f32| half::small(v, 7, 3, 3) as u64;
                f(r) | f(g) << 10 | f(b) << 20 | put(a, 2) << 30
            }
            4 => fixed(r) | fixed(g) << 16,
            5 => fixed(r) | fixed(g) << 16 | fixed(b) << 32 | fixed(a) << 48,
            6 => h(r) | h(g) << 16,
            7 => h(r) | h(g) << 16 | h(b) << 32 | h(a) << 48,
            14 => r.to_bits() as u64,
            15 => r.to_bits() as u64 | (g.to_bits() as u64) << 32,
            _ => 0,
        }
    }

    /// Which bits of a stored word belong to each colour component.
    pub fn component_masks(format: u32) -> [u64; 4] {
        match format {
            0 | 1 => [0xFF, 0xFF00, 0xFF_0000, 0xFF00_0000],
            2 | 3 | 10 | 12 => [0x3FF, 0xF_FC00, 0x3FF0_0000, 0xC000_0000],
            4 | 6 => [0xFFFF, 0xFFFF_0000, 0, 0],
            5 | 7 => [0xFFFF, 0xFFFF_0000, 0xFFFF << 32, 0xFFFF << 48],
            14 => [0xFFFF_FFFF, 0, 0, 0],
            _ => [0xFFFF_FFFF, 0xFFFF_FFFF << 32, 0, 0],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_floats_round_trip() {
        for v in 0..=0xFFFFu16 {
            if v != 0x8000 {
                assert_eq!(half::from_f32(half::to_f32(v)), v, "{v:#x}");
            }
        }
        for v in 0..0x400 {
            assert_eq!(half::small(half::from_7e3(v), 7, 3, 3), v);
        }
        for v in (0..0x100_0000).step_by(977) {
            assert_eq!(half::to_20e4(half::from_20e4(v)), v);
        }
        assert_eq!((half::to_f32(0x3C00), half::from_7e3(3 << 7), half::from_20e4(15 << 20)), (1.0, 1.0, 1.0));
    }

    #[test]
    fn gamma_is_continuous_and_invertible() {
        assert_eq!((from_gamma(0.0), from_gamma(1.0)), (0.0, 1.0));
        for g in 0..=255u32 {
            let v = g as f32 / 255.0;
            assert_eq!((to_gamma(from_gamma(v)) * 255.0).round() as u32, g);
        }
    }

    #[test]
    fn target_words_survive_load_and_store() {
        for f in [0, 2, 3, 4, 5, 6, 7] {
            let mut v = 0x9E37_79B9_7F4A_7C15u64;
            for _ in 0..2000 {
                v = v.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(0x1405_7B7E_F767_814F);
                let w = if target::words(f) == 1 { v >> 32 } else { v };
                // -32768 is a second encoding of -32.
                if matches!(f, 4 | 5) && (0..4).any(|n| (w >> (16 * n)) as u16 == 0x8000) {
                    continue;
                }
                let back = target::store(f, target::load(f, w));
                let diff = (0..4).map(|n| (w >> (16 * n)) as u16 ^ (back >> (16 * n)) as u16);
                assert!(diff.into_iter().all(|d| d == 0 || d == 0x8000), "format {f}: {w:#x} {back:#x}");
            }
        }
    }

    #[test]
    fn a_copied_pixel_is_as_big_as_the_texel_read_back() {
        for f in 0..64 {
            if let Some((_, size)) = encode(f, [0.0; 4]) {
                assert_eq!((block(f).w, block(f).bytes), (1, size), "format {f}");
            }
        }
    }
}
