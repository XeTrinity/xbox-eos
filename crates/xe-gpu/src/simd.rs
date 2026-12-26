//! Sixteen lanes of arithmetic in AVX2 registers. The compiler does not
//! turn loops over sixteen floats into vector code by itself.

use std::arch::x86_64::*;
use std::ops::{Add, BitOr, Div, Mul, Sub};

use crate::shader::{LANES, Mask, V};

#[cfg(not(target_feature = "avx2"))]
compile_error!("xe-gpu needs AVX2: build inside the repository so .cargo/config.toml applies");

#[derive(Clone, Copy)]
pub struct F(__m256, __m256);

macro_rules! lanewise {
    ($($trait:ident $name:ident $f:ident;)*) => {$(
        impl $trait for F {
            type Output = F;
            #[inline(always)]
            fn $name(self, o: F) -> F {
                // SAFETY: AVX2 is on for the whole crate, checked above.
                unsafe { F($f(self.0, o.0), $f(self.1, o.1)) }
            }
        }
    )*};
}
lanewise! {
    Add add _mm256_add_ps;
    Sub sub _mm256_sub_ps;
    Mul mul _mm256_mul_ps;
    Div div _mm256_div_ps;
    BitOr bitor _mm256_or_ps;
}

macro_rules! each {
    ($(|$($a:ident),+| $(#[$doc:meta])* $name:ident = $e:expr;)*) => {$(
        $(#[$doc])*
        #[inline(always)]
        pub fn $name($($a: F),+) -> F {
            // SAFETY: as above.
            unsafe {
                let lo = { $(let $a = $a.0;)+ $e };
                let hi = { $(let $a = $a.1;)+ $e };
                F(lo, hi)
            }
        }
    )*};
}
impl F {
    each! {
        |a, b| eq = _mm256_cmp_ps::<_CMP_EQ_OQ>(a, b);
        |a, b| ne = _mm256_cmp_ps::<_CMP_NEQ_UQ>(a, b);
        |a, b| gt = _mm256_cmp_ps::<_CMP_GT_OQ>(a, b);
        |a, b| ge = _mm256_cmp_ps::<_CMP_GE_OQ>(a, b);
        |m, a, b| /** `a` where the mask is set, `b` elsewhere. */ select = _mm256_blendv_ps(b, a, m);
        |m, a| /** `a` where the mask is set, 0 elsewhere. */ keep = _mm256_and_ps(m, a);
        |m, a| /** `a` where the mask is clear, 0 elsewhere. */ drop = _mm256_andnot_ps(m, a);
        |a| floor = _mm256_floor_ps(a);
        |a| trunc = _mm256_round_ps::<{ _MM_FROUND_TO_ZERO | _MM_FROUND_NO_EXC }>(a);
        |a| sqrt = _mm256_sqrt_ps(a);
        |a| abs = _mm256_andnot_ps(_mm256_set1_ps(-0.0), a);
        |a| neg = _mm256_xor_ps(_mm256_set1_ps(-0.0), a);
        |a| /** To 0..1; NaN stays. */
            clamp = _mm256_min_ps(_mm256_set1_ps(1.0), _mm256_max_ps(_mm256_setzero_ps(), a));
        |a| /** To 0..1; NaN becomes 0. */
            saturate = _mm256_min_ps(_mm256_max_ps(a, _mm256_setzero_ps()), _mm256_set1_ps(1.0));
    }

    #[inline(always)]
    pub fn splat(v: f32) -> F {
        // SAFETY: as above.
        unsafe { F(_mm256_set1_ps(v), _mm256_set1_ps(v)) }
    }

    #[inline(always)]
    pub fn load(v: &V) -> F {
        // SAFETY: V is sixteen floats and the loads are unaligned ones.
        unsafe { F(_mm256_loadu_ps(v.as_ptr()), _mm256_loadu_ps(v.as_ptr().add(8))) }
    }

    #[inline(always)]
    pub fn store(self, v: &mut V) {
        // SAFETY: as for load.
        unsafe {
            _mm256_storeu_ps(v.as_mut_ptr(), self.0);
            _mm256_storeu_ps(v.as_mut_ptr().add(8), self.1);
        }
    }

    #[inline(always)]
    pub fn map(self, f: impl Fn(f32) -> f32) -> F {
        let mut v = [0.0; LANES];
        self.store(&mut v);
        F::load(&v.map(f))
    }

    /// A mask from a bit per lane.
    #[inline(always)]
    pub fn mask(m: Mask) -> F {
        // SAFETY: as above.
        unsafe {
            let bits = _mm256_setr_epi32(1, 2, 4, 8, 16, 32, 64, 128);
            let half = |m: i32| _mm256_castsi256_ps(_mm256_cmpeq_epi32(_mm256_and_si256(_mm256_set1_epi32(m), bits), bits));
            F(half(m as i32), half(m as i32 >> 8))
        }
    }

    /// Byte `n` of each word as a float from 0 to 1.
    #[inline(always)]
    pub fn unorm8(words: &[u32; LANES], n: i32) -> F {
        // SAFETY: sixteen words, unaligned loads.
        unsafe {
            let half = |p: *const u32| {
                let w = _mm256_srl_epi32(_mm256_loadu_si256(p.cast()), _mm_cvtsi32_si128(8 * n));
                _mm256_div_ps(_mm256_cvtepi32_ps(_mm256_and_si256(w, _mm256_set1_epi32(0xFF))), _mm256_set1_ps(255.0))
            };
            F(half(words.as_ptr()), half(words.as_ptr().add(8)))
        }
    }

    /// Round to 0..=255 (NaN is 0) and merge into byte `n` of each word.
    #[inline(always)]
    pub fn put_unorm8(self, words: &mut [u32; LANES], n: i32) {
        let v = F::saturate(self);
        // SAFETY: sixteen words, unaligned loads and stores.
        unsafe {
            // Doubles, so that halves round up exactly.
            let quarter = |v: __m128| {
                let v = _mm256_mul_pd(_mm256_cvtps_pd(v), _mm256_set1_pd(255.0));
                _mm256_cvttpd_epi32(_mm256_add_pd(v, _mm256_set1_pd(0.5)))
            };
            let half = |v: __m256, p: *mut u32| {
                let i = _mm256_set_m128i(quarter(_mm256_extractf128_ps::<1>(v)), quarter(_mm256_castps256_ps128(v)));
                let i = _mm256_sll_epi32(i, _mm_cvtsi32_si128(8 * n));
                _mm256_storeu_si256(p.cast(), _mm256_or_si256(i, _mm256_loadu_si256(p.cast())));
            };
            half(v.0, words.as_mut_ptr());
            half(v.1, words.as_mut_ptr().add(8));
        }
    }
}

/// What is worked out for a pixel quad before it is shaded.
pub mod quad {
    use super::*;
    use crate::shader::QUAD;

    /// A 64-bit integer for each pixel.
    #[derive(Clone, Copy)]
    pub struct Edge(__m256i);

    impl Edge {
        #[inline(always)]
        pub fn new(v: [i64; QUAD]) -> Edge {
            // SAFETY: AVX2 is on for the whole crate, checked above.
            unsafe { Edge(_mm256_setr_epi64x(v[0], v[1], v[2], v[3])) }
        }

        #[inline(always)]
        pub fn add(self, o: Edge) -> Edge {
            // SAFETY: as above.
            unsafe { Edge(_mm256_add_epi64(self.0, o.0)) }
        }

        /// A bit for each pixel where none of the values is negative.
        #[inline(always)]
        pub fn inside(e: [Edge; 3]) -> u8 {
            // SAFETY: as above.
            unsafe { !_mm256_movemask_pd(_mm256_castsi256_pd(_mm256_or_si256(_mm256_or_si256(e[0].0, e[1].0), e[2].0))) as u8 & 15 }
        }
    }

    /// `(a * x + b * y + c) * k` for the quad at `x`, `y`, worked out in
    /// doubles.
    #[derive(Clone, Copy)]
    pub struct Plane(__m128);

    impl Plane {
        #[inline(always)]
        pub fn new(x: i32, y: i32, [a, b, c]: [f64; 3], k: f64) -> Plane {
            let (x, y) = (x as f64, y as f64);
            // SAFETY: as above.
            unsafe {
                let ax = _mm256_mul_pd(_mm256_set1_pd(a), _mm256_setr_pd(x, x + 1.0, x, x + 1.0));
                let by = _mm256_mul_pd(_mm256_set1_pd(b), _mm256_setr_pd(y, y, y + 1.0, y + 1.0));
                let v = _mm256_add_pd(_mm256_add_pd(ax, by), _mm256_set1_pd(c));
                Plane(_mm256_cvtpd_ps(_mm256_mul_pd(v, _mm256_set1_pd(k))))
            }
        }

        #[inline(always)]
        pub fn load(v: &[f32; QUAD]) -> Plane {
            // SAFETY: four floats, an unaligned load.
            unsafe { Plane(_mm_loadu_ps(v.as_ptr())) }
        }

        #[inline(always)]
        pub fn splat(v: f32) -> Plane {
            // SAFETY: as above.
            unsafe { Plane(_mm_set1_ps(v)) }
        }

        /// To 24 bits: 0 to 1 in even steps, halves away from zero. NaN is 0.
        #[inline(always)]
        pub fn unorm24(self) -> Words {
            // SAFETY: as above.
            unsafe {
                let v = _mm_min_ps(_mm_max_ps(self.0, _mm_setzero_ps()), _mm_set1_ps(1.0));
                // A product of 24 by 24 bits leaves room for the half.
                let v = _mm256_mul_pd(_mm256_cvtps_pd(v), _mm256_set1_pd(0xFF_FFFF as f64));
                Words(_mm256_cvttpd_epi32(_mm256_add_pd(v, _mm256_set1_pd(0.5))))
            }
        }

        /// To the 20e4 format: the same as [`crate::format::half::to_20e4`].
        #[inline(always)]
        pub fn float24(self) -> Words {
            // SAFETY: as above.
            unsafe {
                // From 2 on everything is the largest value.
                let v = _mm_min_ps(_mm_max_ps(self.0, _mm_setzero_ps()), _mm_set1_ps(4.0));
                let e = _mm_sub_epi32(_mm_srli_epi32::<23>(_mm_castps_si128(v)), _mm_set1_epi32(127));
                let e = _mm_max_epi32(e, _mm_set1_epi32(-14));
                let unit = _mm_castsi128_ps(_mm_slli_epi32::<23>(_mm_sub_epi32(_mm_set1_epi32(127 + 20), e)));
                let m = _mm_round_ps::<{ _MM_FROUND_TO_NEAREST_INT | _MM_FROUND_NO_EXC }>(_mm_mul_ps(v, unit));
                let steps = _mm_slli_epi32::<20>(_mm_add_epi32(e, _mm_set1_epi32(14)));
                Words(_mm_min_epi32(_mm_add_epi32(steps, _mm_cvttps_epi32(m)), _mm_set1_epi32(0xFF_FFFF)))
            }
        }
    }

    /// A 32-bit integer for each pixel.
    #[derive(Clone, Copy)]
    pub struct Words(__m128i);

    macro_rules! words {
        ($(|$($a:ident),+| $(#[$doc:meta])* $name:ident = $e:expr;)*) => {$(
            $(#[$doc])*
            #[inline(always)]
            pub fn $name($($a: Words),+) -> Words {
                // SAFETY: as above.
                unsafe {
                    $(let $a = $a.0;)+
                    Words($e)
                }
            }
        )*};
    }

    impl Words {
        words! {
            |a, b| add = _mm_add_epi32(a, b);
            |a, b| sub = _mm_sub_epi32(a, b);
            |a, b| and = _mm_and_si128(a, b);
            |a, b| or = _mm_or_si128(a, b);
            |a, b| /** `b` without the bits of `a`. */ without = _mm_andnot_si128(a, b);
            |a, b| min = _mm_min_epi32(a, b);
            |a, b| max = _mm_max_epi32(a, b);
            |a, b| eq = _mm_cmpeq_epi32(a, b);
            |a, b| gt = _mm_cmpgt_epi32(a, b);
            |m, a, b| /** `a` where the mask is set, `b` elsewhere. */ select = _mm_blendv_epi8(b, a, m);
            |a| up8 = _mm_slli_epi32::<8>(a);
            |a| down8 = _mm_srli_epi32::<8>(a);
        }

        #[inline(always)]
        pub fn splat(v: u32) -> Words {
            // SAFETY: as above.
            unsafe { Words(_mm_set1_epi32(v as i32)) }
        }

        #[inline(always)]
        pub fn load(v: [u32; QUAD]) -> Words {
            // SAFETY: four words, an unaligned load.
            unsafe { Words(_mm_loadu_si128(v.as_ptr().cast())) }
        }

        #[inline(always)]
        pub fn store(self) -> [u32; QUAD] {
            let mut v = [0; QUAD];
            // SAFETY: as for load.
            unsafe { _mm_storeu_si128(v.as_mut_ptr().cast(), self.0) };
            v
        }

        /// A bit for each pixel whose mask is set.
        #[inline(always)]
        pub fn bits(self) -> u8 {
            // SAFETY: as above.
            unsafe { _mm_movemask_ps(_mm_castsi128_ps(self.0)) as u8 }
        }
    }

    impl F {
        /// Four quads side by side.
        #[inline(always)]
        pub fn quads(v: [Plane; LANES / QUAD]) -> F {
            // SAFETY: as above.
            unsafe { F(_mm256_set_m128(v[1].0, v[0].0), _mm256_set_m128(v[3].0, v[2].0)) }
        }

        /// The components of a vector for each quad, the same in all its
        /// pixels.
        #[inline(always)]
        pub fn spread(v: [&[f32; 4]; LANES / QUAD]) -> [F; 4] {
            // SAFETY: four floats each, unaligned loads.
            unsafe {
                let pair = |a: &[f32; 4], b: &[f32; 4]| _mm256_set_m128(_mm_loadu_ps(b.as_ptr()), _mm_loadu_ps(a.as_ptr()));
                let (lo, hi) = (pair(v[0], v[1]), pair(v[2], v[3]));
                [
                    F(_mm256_permute_ps::<0x00>(lo), _mm256_permute_ps::<0x00>(hi)),
                    F(_mm256_permute_ps::<0x55>(lo), _mm256_permute_ps::<0x55>(hi)),
                    F(_mm256_permute_ps::<0xAA>(lo), _mm256_permute_ps::<0xAA>(hi)),
                    F(_mm256_permute_ps::<0xFF>(lo), _mm256_permute_ps::<0xFF>(hi)),
                ]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::quad::Plane;
    use crate::format::half;

    #[test]
    fn depth_is_stored_like_one_value_at_a_time() {
        let odd = [f32::NAN, f32::NEG_INFINITY, f32::MAX, -0.0, -1.0, f32::MIN_POSITIVE, 1e-40, 1.0, 1.9999999, 2.0, 3.0, 1e30];
        let near = |v: f32| [v.next_down(), v, v.next_up()];
        // Every exponent, and values halfway between two steps.
        let powers = (-40..3).flat_map(|e| near(2f32.powi(e)));
        let halves = (0..4000).flat_map(|n| near(((n * 4099) as f64 + 0.5) as f32 / 0xFF_FFFF as f32));
        let mut v: Vec<f32> = odd.into_iter().chain(powers).chain(halves).collect();
        let mut seed = 1u32;
        v.extend((0..100_000).map(|_| {
            seed = seed.wrapping_mul(0x915F_77F5).wrapping_add(0x9E37_79B9);
            f32::from_bits(seed >> 2)
        }));
        for v in v.as_chunks::<4>().0 {
            let float = v.map(|z| half::to_20e4(z.max(0.0)));
            let fixed = v.map(|z| (z.clamp(0.0, 1.0) as f64 * 0xFF_FFFF as f64).round() as u32);
            assert_eq!(Plane::load(v).float24().store(), float, "{v:?}");
            assert_eq!(Plane::load(v).unorm24().store(), fixed, "{v:?}");
        }
    }
}

/// `a & !m | b & m` for sixteen words.
#[inline(always)]
pub fn merge(a: &[u32; LANES], b: &[u32; LANES], m: u32) -> [u32; LANES] {
    std::array::from_fn(|i| a[i] & !m | b[i] & m)
}
