//! Software rendering for the Xenos GPU: shaders, rasterization, embedded
//! DRAM and resolves. Works from the register file; the command processor
//! that fills it lives in `xe-machine`.

pub mod draw;
pub mod edram;
pub mod fetch;
pub mod format;
pub mod scanout;
pub mod shader;
mod simd;

pub use draw::{Indices, Renderer};
