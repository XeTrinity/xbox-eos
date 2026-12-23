//! The inverse MDCT, as a DCT-IV worked out with a complex FFT of half the
//! size.

use std::f64::consts::PI;
use std::sync::LazyLock;

use crate::FRAME;

type Complex = [f32; 2];

fn mul(a: Complex, b: Complex) -> Complex {
    [a[0] * b[0] - a[1] * b[1], a[0] * b[1] + a[1] * b[0]]
}

fn turn(angle: f64) -> Complex {
    [angle.cos() as f32, angle.sin() as f32]
}

struct Size {
    /// Applied before and after the FFT.
    twist: Vec<Complex>,
    /// Roots of unity for its largest stage.
    roots: Vec<Complex>,
    /// Rising half of the sine window.
    window: Vec<f32>,
}

/// For blocks of 512, 256 and 128 samples.
static SIZES: LazyLock<[Size; 3]> = LazyLock::new(|| {
    [0, 1, 2].map(|shift| {
        let n = FRAME >> shift;
        let m = n / 2;
        Size {
            twist: (0..m).map(|i| turn(-PI * (8 * i + 1) as f64 / (8 * n) as f64)).collect(),
            roots: (0..m / 2).map(|i| turn(-2.0 * PI * i as f64 / m as f64)).collect(),
            window: (0..n).map(|i| ((i as f64 + 0.5) * PI / (2 * n) as f64).sin() as f32).collect(),
        }
    })
});

fn size(n: usize) -> &'static Size {
    &SIZES[(FRAME / n).trailing_zeros() as usize]
}

fn fft(x: &mut [Complex], roots: &[Complex]) {
    let n = x.len();
    let shift = usize::BITS - n.trailing_zeros();
    for i in 0..n {
        let j = i.reverse_bits() >> shift;
        if i < j {
            x.swap(i, j);
        }
    }
    let mut half = 1;
    while half < n {
        let stride = n / 2 / half;
        for block in x.chunks_exact_mut(2 * half) {
            let (a, b) = block.split_at_mut(half);
            for (i, (a, b)) in a.iter_mut().zip(b).enumerate() {
                let t = mul(*b, roots[i * stride]);
                *b = [a[0] - t[0], a[1] - t[1]];
                *a = [a[0] + t[0], a[1] + t[1]];
            }
        }
        half *= 2;
    }
}

/// The middle half of the inverse MDCT of `x`, in place. The outer
/// quarters are mirror images of it.
pub fn inverse(x: &mut [f32]) {
    let n = x.len();
    let s = size(n);
    let mut z = [[0.0; 2]; FRAME / 2];
    let z = &mut z[..n / 2];
    for (i, z) in z.iter_mut().enumerate() {
        *z = mul([x[2 * i], x[n - 1 - 2 * i]], s.twist[i]);
    }
    fft(z, &s.roots);
    let scale = 2.0 / n as f32;
    for (i, z) in z.iter().enumerate() {
        let v = mul(*z, s.twist[i]);
        x[n - 1 - 2 * i] = v[0] * scale;
        x[2 * i] = -v[1] * scale;
    }
}

/// Cross-fade two blocks where they meet: `x` holds the end of one and the
/// start of the next, and together they undo each other's mirror images.
pub fn overlap(x: &mut [f32]) {
    let n = x.len();
    let w = &size(n).window;
    for i in 0..n / 2 {
        let j = n - 1 - i;
        (x[i], x[j]) = (x[i] * w[j] - x[j] * w[i], x[i] * w[i] + x[j] * w[j]);
    }
}
