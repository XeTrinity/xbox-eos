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

    /// `(a * x + b * y + c) * k`, worked out in doubles.
    #[inline(always)]
    pub fn plane(x: &[i32; LANES], y: &[i32; LANES], a: f64, b: f64, c: f64, k: f64) -> F {
        // SAFETY: sixteen integers, unaligned loads.
        unsafe {
            let quarter = |n: usize| {
                let load = |p: &[i32; LANES]| _mm256_cvtepi32_pd(_mm_loadu_si128(p.as_ptr().add(n).cast()));
                let ax = _mm256_mul_pd(_mm256_set1_pd(a), load(x));
                let by = _mm256_mul_pd(_mm256_set1_pd(b), load(y));
                let v = _mm256_add_pd(_mm256_add_pd(ax, by), _mm256_set1_pd(c));
                _mm256_cvtpd_ps(_mm256_mul_pd(v, _mm256_set1_pd(k)))
            };
            F(_mm256_set_m128(quarter(4), quarter(0)), _mm256_set_m128(quarter(12), quarter(8)))
        }
    }
}

/// `a & !m | b & m` for sixteen words.
#[inline(always)]
pub fn merge(a: &[u32; LANES], b: &[u32; LANES], m: u32) -> [u32; LANES] {
    std::array::from_fn(|i| a[i] & !m | b[i] & m)
}
