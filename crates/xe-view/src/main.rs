//! The console in a window without the launcher, for development.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    xe_view::run(std::env::args().skip(1))
}
