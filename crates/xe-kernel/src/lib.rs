//! A kernel for the console, written in Rust.
//!
//! It takes the place of the one in the NAND, so that the console starts from
//! Microsoft's system update alone. Programs from the update run unchanged on
//! the emulated processor. Where they call the kernel, the call ends up here.
//!
//! Nothing here is translated from Microsoft's kernel. What a call does comes
//! from public documentation, from other open source projects (named where it
//! matters) and from watching what the real kernel answers.

mod after;
mod calls;
mod drive;
pub mod files;
mod fonts;
mod guest;
mod installed;
pub mod kernel;
mod layout;
pub mod lzx;
pub mod memory;
pub mod modules;
pub mod objects;
pub mod package;
mod plugs;
mod prologue;
mod public_key;
pub mod region;
pub mod settings;
pub mod storage;
#[cfg(test)]
mod tests;
pub mod threads;
mod title;
mod unwind;
pub mod update;
pub mod xex;
