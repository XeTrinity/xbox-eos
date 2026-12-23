//! Floating-point operations in the FPSCR's directed rounding modes, done by
//! the host's own unit with its rounding control changed for one operation.

#[derive(Clone, Copy)]
pub enum Op {
    Add(f64, f64),
    Mul(f64, f64),
    Div(f64, f64),
    Sqrt(f64),
    /// First times second plus third, rounded once.
    MulAdd(f64, f64, f64),
    ToSingle(f64),
    FromInt(i64),
}

/// A result, and whether it was too large for its format.
#[derive(Clone, Copy)]
pub struct Rounded {
    pub value: f64,
    pub overflow: bool,
}

impl Op {
    /// Round to nearest. Overflow then shows as an infinity.
    fn nearest(self) -> f64 {
        match self {
            Op::Add(a, b) => a + b,
            Op::Mul(a, b) => a * b,
            Op::Div(a, b) => a / b,
            Op::Sqrt(a) => a.sqrt(),
            Op::MulAdd(a, b, c) => a.mul_add(b, c),
            Op::ToSingle(a) => a as f32 as f64,
            Op::FromInt(a) => a as f64,
        }
    }

    /// `mode`: the FPSCR's RN field.
    #[inline]
    pub fn round(self, mode: u32) -> Rounded {
        #[cfg(target_arch = "x86_64")]
        if mode != 0 && (!matches!(self, Op::MulAdd(..)) || is_x86_feature_detected!("fma")) {
            return directed(self, mode);
        }
        let _ = mode;
        Rounded { value: self.nearest(), overflow: false }
    }
}

#[cfg(target_arch = "x86_64")]
#[cold]
fn directed(op: Op, mode: u32) -> Rounded {
    use std::arch::asm;
    const OVERFLOW: u32 = 1 << 3;
    // All exceptions masked, all flags clear; the host numbers the modes
    // nearest, down, up, zero.
    let control = 0x1F80 | [0u32, 3, 2, 1][mode as usize & 3] << 13;
    let mut flags = 0u32;
    // SAFETY: the operation is the only thing between setting MXCSR and
    // putting it back, and MulAdd only comes here when the host has FMA.
    macro_rules! with_mode {
        ($code:literal, $($operands:tt)*) => {{
            let old = 0u32;
            unsafe {
                asm!(
                    "stmxcsr [{old}]", "ldmxcsr [{new}]", $code, "stmxcsr [{flags}]", "ldmxcsr [{old}]",
                    old = in(reg) &old, new = in(reg) &control, flags = in(reg) &mut flags,
                    $($operands)*
                    options(nostack),
                );
            }
        }};
    }
    let mut value;
    match op {
        Op::Add(a, b) => {
            value = a;
            with_mode!("addsd {a}, {b}", a = inout(xmm_reg) value, b = in(xmm_reg) b,);
        }
        Op::Mul(a, b) => {
            value = a;
            with_mode!("mulsd {a}, {b}", a = inout(xmm_reg) value, b = in(xmm_reg) b,);
        }
        Op::Div(a, b) => {
            value = a;
            with_mode!("divsd {a}, {b}", a = inout(xmm_reg) value, b = in(xmm_reg) b,);
        }
        Op::Sqrt(a) => {
            value = a;
            with_mode!("sqrtsd {a}, {a}", a = inout(xmm_reg) value,);
        }
        Op::MulAdd(a, b, c) => {
            value = a;
            with_mode!("vfmadd213sd {a}, {b}, {c}", a = inout(xmm_reg) value, b = in(xmm_reg) b, c = in(xmm_reg) c,);
        }
        Op::ToSingle(a) => {
            value = a;
            with_mode!("cvtsd2ss {a}, {a}\ncvtss2sd {a}, {a}", a = inout(xmm_reg) value,);
        }
        Op::FromInt(n) => {
            value = 0.0;
            with_mode!("cvtsi2sd {a}, {n}", a = inout(xmm_reg) value, n = in(reg) n,);
        }
    }
    Rounded { value, overflow: flags & OVERFLOW != 0 }
}
