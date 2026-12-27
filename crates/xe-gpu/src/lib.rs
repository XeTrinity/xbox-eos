//! Rendering for the Xenos GPU: shaders, rasterization, embedded DRAM and
//! resolves, in software and (`host`) on the PC's graphics card. Works from
//! the register file; the command processor that fills it lives in
//! `xe-machine`.

pub mod draw;
pub mod edram;
pub mod fetch;
pub mod format;
mod graphics;
pub mod host;
pub mod scanout;
pub mod shader;
mod simd;
mod stream;
pub mod trace;

pub use draw::{Indices, Renderer};
pub use graphics::Graphics;
