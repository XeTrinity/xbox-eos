//! The user's drives.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::{DialogExt, FilePath};
use xe_boot::drives::{self, Drive};
use xe_boot::settings::Settings;

use crate::console::Console;
use crate::setup::Known;
use crate::{Home, lock};

const HELD: &str = "The console has this drive. Disconnect it if it is a USB drive, or turn the console off.";

#[derive(Default)]
pub struct Drives {
    /// Held while the launcher has drives open.
    pub looking: Mutex<()>,
    working: AtomicBool,
}

/// How far a long piece of work is. There is no telling while `all` is 0.
#[derive(Clone, Serialize)]
pub struct Progress {
    pub done: u64,
    pub all: u64,
}

impl Drives {
    pub fn busy(&self) -> bool {
        self.working.load(SeqCst)
    }

    /// Do something that takes long with a drive, one at a time.
    fn work<T>(
        &self,
        on: bool,
        home: &Path,
        drive: &Path,
        progress: &Channel<Progress>,
        work: impl FnOnce(&mut dyn FnMut(u64, u64)) -> Result<T, String>,
    ) -> Result<T, String> {
        /// Lets others work again, also after a panic.
        struct Done<'a>(&'a AtomicBool);
        impl Drop for Done<'_> {
            fn drop(&mut self) {
                self.0.store(false, SeqCst);
            }
        }
        if self.working.swap(true, SeqCst) {
            return Err("Wait until the other work on a drive is done.".into());
        }
        let _done = Done(&self.working);
        let _looking = lock(&self.looking);
        if on && Settings::load(home).0.has(home, drive) {
            return Err(HELD.into());
        }
        let _ = progress.send(Progress { done: 0, all: 0 });
        let mut told = Instant::now();
        work(&mut |done, all| {
            if told.elapsed() > Duration::from_millis(100) {
                told = Instant::now();
                let _ = progress.send(Progress { done, all });
            }
        })
    }
}

fn paths(picked: Vec<FilePath>) -> Vec<PathBuf> {
    picked.into_iter().filter_map(|f| f.into_path().ok()).collect()
}

#[tauri::command(async)]
pub fn drives(home: State<'_, Home>, console: State<'_, Console>, drives: State<'_, Drives>, known: State<'_, Known>) -> Vec<Drive> {
    let _looking = lock(&drives.looking);
    drives::look(&home.0, &Settings::load(&home.0).0, console.drives().as_deref(), || known.dashboard(&home.0))
}

#[tauri::command(async)]
pub fn pick_drive_folder(app: AppHandle, window: tauri::Window) -> Option<PathBuf> {
    let picked = app.dialog().file().set_parent(&window).set_title("Folder for the drive").blocking_pick_folder();
    picked?.into_path().ok()
}

#[tauri::command]
pub fn new_drive_name(folder: PathBuf, usb: bool) -> String {
    drives::new_name(&folder, usb)
}

/// Make a drive. It goes into the console if that has room for it.
#[tauri::command(async)]
pub fn make_drive(
    home: State<'_, Home>,
    console: State<'_, Console>,
    folder: PathBuf,
    name: String,
    gb: u64,
    usb: bool,
) -> Result<(), String> {
    let path = drives::make(&folder, &name, gb, usb)?;
    let s = drives::link(&home.0, std::slice::from_ref(&path))?;
    let room = if usb { s.usb.len() < drives::USB_DRIVES } else { s.drive.is_none() };
    if room && !console.on() {
        drives::connect(&home.0, &path)?;
    }
    Ok(())
}

/// Put a drive into the console, a hard drive in place of the one there. While the
/// console is on it takes only USB drives, and changes the settings itself.
#[tauri::command(async)]
pub fn connect_drive(home: State<'_, Home>, console: State<'_, Console>, drives: State<'_, Drives>, path: PathBuf) -> Result<(), String> {
    let _looking = lock(&drives.looking);
    if console.on() { console.change_drive(true, &path) } else { drives::connect(&home.0, &path).map(drop) }
}

#[tauri::command(async)]
pub fn disconnect_drive(
    home: State<'_, Home>,
    console: State<'_, Console>,
    drives: State<'_, Drives>,
    path: PathBuf,
) -> Result<(), String> {
    let _looking = lock(&drives.looking);
    if console.on() { console.change_drive(false, &path) } else { drives::disconnect(&home.0, &path).map(drop) }
}

/// List drives from anywhere. Without files the user is asked for them.
#[tauri::command(async)]
pub fn add_drives(app: AppHandle, window: tauri::Window, home: State<'_, Home>, files: Option<Vec<PathBuf>>) -> Result<(), String> {
    let ask = || {
        let dialog = app.dialog().file().set_parent(&window).set_title("Drives").add_filter("Drives of xbox-eos", &["img"]);
        paths(dialog.blocking_pick_files().unwrap_or_default())
    };
    let files = files.unwrap_or_else(ask);
    if files.is_empty() {
        return Ok(());
    }
    drives::link(&home.0, &files).map(drop)
}

#[tauri::command(async)]
pub fn unlink_drive(home: State<'_, Home>, console: State<'_, Console>, path: PathBuf) -> Result<(), String> {
    if console.on() && Settings::load(&home.0).0.has(&home.0, &path) {
        return Err(HELD.into());
    }
    drives::unlink(&home.0, &path).map(drop)
}

#[tauri::command(async)]
pub fn format_drive(
    home: State<'_, Home>,
    console: State<'_, Console>,
    drives: State<'_, Drives>,
    drive: PathBuf,
    progress: Channel<Progress>,
) -> Result<(), String> {
    drives.work(console.on(), &home.0, &drive, &progress, |_| drives::format(&drive))
}

#[tauri::command(async)]
pub fn grow_drive(
    home: State<'_, Home>,
    console: State<'_, Console>,
    drives: State<'_, Drives>,
    drive: PathBuf,
    gb: u64,
    progress: Channel<Progress>,
) -> Result<(), String> {
    drives.work(console.on(), &home.0, &drive, &progress, |p| drives::grow(&drive, gb, p))
}

/// Install packages, and tell what came of it. Without files the user is asked
/// for them, and may choose none.
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
pub fn install(
    app: AppHandle,
    window: tauri::Window,
    home: State<'_, Home>,
    console: State<'_, Console>,
    drives: State<'_, Drives>,
    drive: PathBuf,
    files: Option<Vec<PathBuf>>,
    progress: Channel<Progress>,
) -> Result<Option<String>, String> {
    let ask = || paths(app.dialog().file().set_parent(&window).set_title("Packages to install").blocking_pick_files().unwrap_or_default());
    let files = files.unwrap_or_else(ask);
    if files.is_empty() {
        return Ok(None);
    }
    drives.work(console.on(), &home.0, &drive, &progress, |p| drives::install(&drive, &files, p)).map(Some)
}

/// Copy something off a drive into a folder the user chooses, and tell which.
#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
pub fn copy_out(
    app: AppHandle,
    window: tauri::Window,
    home: State<'_, Home>,
    console: State<'_, Console>,
    drives: State<'_, Drives>,
    drive: PathBuf,
    path: Vec<String>,
    progress: Channel<Progress>,
) -> Result<Option<PathBuf>, String> {
    let picked = app.dialog().file().set_parent(&window).set_title("Copy it to").blocking_pick_folder();
    let Some(to) = picked.and_then(|f| f.into_path().ok()) else { return Ok(None) };
    drives.work(console.on(), &home.0, &drive, &progress, |p| drives::copy_out(&drive, &path, &to, p))?;
    Ok(Some(to))
}
