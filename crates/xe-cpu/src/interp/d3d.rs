//! Direct3D vertex format conversion: `vpkd3d128` and `vupkd3d128`.
//!
//! The unpacked side holds each integer as a float whose low mantissa bits
//! are the integer itself: 3.0 plus n units for signed values, 1.0 plus n
//! units for unsigned ones. A multiply-add then scales it.

use super::vmx::{from_words, words};

pub const ONE: u32 = 0x3F80_0000;
pub const THREE: u32 = 0x4040_0000;
pub const QNAN: u32 = 0x7FC0_0000;

pub const COLOR: u32 = 0;
pub const SHORT2: u32 = 1;
pub const PACKED32: u32 = 2;
pub const HALF2: u32 = 3;
pub const SHORT4: u32 = 4;
pub const HALF4: u32 = 5;
pub const PACKED64: u32 = 6;

/// 3.0 + the signed `n`-bit field at `at`. The most negative value has no
/// partner and reads as NaN.
fn signed(v: u64, at: u32, n: u32) -> u32 {
    let s = ((v >> at) << (64 - n)) as i64 >> (64 - n);
    if s == -1 << (n - 1) { QNAN } else { (THREE as i64 + s) as u32 }
}

fn unsigned(v: u64, at: u32, n: u32) -> u32 {
    ONE | (v >> at) as u32 & ((1 << n) - 1)
}

/// Clamp to what an `n`-bit signed field around 3.0 can hold and take it.
fn pack_signed(v: u32, n: u32) -> u64 {
    let max = (1i64 << (n - 1)) - 1;
    clamp(v, THREE as i64 - max, THREE as i64 + max) & ((1 << n) - 1)
}

fn pack_unsigned(v: u32, n: u32) -> u64 {
    let max = (1i64 << n) - 1;
    clamp(v, THREE as i64, THREE as i64 + max) & max as u64
}

/// Floating-point clamp between two positive bit patterns; NaN goes low.
fn clamp(v: u32, lo: i64, hi: i64) -> u64 {
    let (f, l, h) = (f32::from_bits(v), f32::from_bits(lo as u32), f32::from_bits(hi as u32));
    if f > h {
        hi as u64
    } else if f >= l {
        v as u64
    } else {
        lo as u64
    }
}

/// The console's half float: no infinity or NaN, denormals are zero.
fn from_half(v: u64) -> u32 {
    let v = v as u32;
    let (s, e, m) = ((v & 0x8000) << 16, v >> 10 & 31, v & 0x3FF);
    if e == 0 { s } else { s | (e + 112) << 23 | m << 13 }
}

fn to_half(v: u32) -> u64 {
    let (s, a) = (v >> 16 & 0x8000, v & 0x7FFF_FFFF);
    (s | if a > 0x47FF_E000 {
        0x7FFF
    } else if a < 113 << 23 {
        0
    } else {
        (a - (112 << 23)) >> 13
    }) as u64
}

pub fn unpack(kind: u32, vb: u128) -> Option<u128> {
    let v = vb as u64;
    let h = |at: u32| from_half(v >> at & 0xFFFF);
    Some(from_words(match kind {
        COLOR => [unsigned(v, 16, 8), unsigned(v, 8, 8), unsigned(v, 0, 8), unsigned(v, 24, 8)],
        SHORT2 => [signed(v, 16, 16), signed(v, 0, 16), 0, ONE],
        PACKED32 => [signed(v, 0, 10), signed(v, 10, 10), signed(v, 20, 10), unsigned(v, 30, 2)],
        HALF2 => [h(16), h(0), 0, ONE],
        SHORT4 => [signed(v, 48, 16), signed(v, 32, 16), signed(v, 16, 16), signed(v, 0, 16)],
        HALF4 => [h(48), h(32), h(16), h(0)],
        PACKED64 => [signed(v, 0, 20), signed(v, 20, 20), signed(v, 40, 20), unsigned(v, 60, 4)],
        _ => return None,
    }))
}

/// Pack `vb` and place it in `vd`. `size` is 1 for a 32-bit result, 2 or 3
/// for a 64-bit one; `shift` moves it left by that many words.
pub fn pack(kind: u32, size: u32, shift: usize, vd: u128, vb: u128) -> Option<u128> {
    let [x, y, z, w] = words(vb);
    let v: u64 = match kind {
        COLOR => pack_unsigned(w, 8) << 24 | pack_unsigned(x, 8) << 16 | pack_unsigned(y, 8) << 8 | pack_unsigned(z, 8),
        SHORT2 => pack_signed(x, 16) << 16 | pack_signed(y, 16),
        PACKED32 => pack_unsigned(w, 2) << 30 | pack_signed(z, 10) << 20 | pack_signed(y, 10) << 10 | pack_signed(x, 10),
        HALF2 => to_half(x) << 16 | to_half(y),
        SHORT4 => pack_signed(x, 16) << 48 | pack_signed(y, 16) << 32 | pack_signed(z, 16) << 16 | pack_signed(w, 16),
        HALF4 => to_half(x) << 48 | to_half(y) << 32 | to_half(z) << 16 | to_half(w),
        PACKED64 => pack_unsigned(w, 4) << 60 | pack_signed(z, 20) << 40 | pack_signed(y, 20) << 20 | pack_signed(x, 20),
        _ => return None,
    };
    let (hi, lo) = ((v >> 32) as u32, v as u32);
    let mut out = words(vd);
    match (size, shift) {
        (1, _) => out[3 - shift] = lo,
        (2, 3) => out[0] = lo,
        (3, 3) => out[3] = hi,
        (2 | 3, _) => (out[2 - shift], out[3 - shift]) = (hi, lo),
        _ => return None,
    }
    Some(from_words(out))
}
