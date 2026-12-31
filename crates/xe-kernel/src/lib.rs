//! A kernel for the console, written in Rust.
//!
//! It takes the place of the one in the NAND, so that the console starts from
//! Microsoft's system update alone. Programs from the update run unchanged on
//! the emulated processor. Where they call the kernel, the call ends up here.
//!
//! Nothing here is translated from Microsoft's kernel. What a call does comes
//! from public documentation, from other open source projects (named where it
//! matters) and from watching what the real kernel answers.

pub mod kernel;
pub mod lzx;
pub mod package;
pub mod storage;
pub mod update;
pub mod xex;
