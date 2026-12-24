//! Turning the user's files into a console. The keys stay on this side: the
//! page is only told what was found and whether it fits.

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use xe_boot::setup::{self, Collection};
use xe_boot::{BootConfig, drives};

use crate::{Home, lock};

#[derive(Default)]
pub struct Files(Mutex<Collection>);

#[derive(Serialize)]
#[serde(tag = "state", content = "text", rename_all = "snake_case")]
enum Need {
    Good(String),
    Missing,
    Bad(String),
}

impl From<setup::State> for Need {
    fn from(s: setup::State) -> Need {
        match s {
            setup::State::Good(what) => Need::Good(what),
            setup::State::Missing => Need::Missing,
            setup::State::Bad(why) => Need::Bad(why),
        }
    }
}

#[derive(Serialize)]
pub struct Setup {
    /// Whether all that a console cannot start without is there.
    ready: bool,
    nand: Need,
    fuses: Need,
    onebl: Need,
    security_value: Need,
    warnings: Vec<String>,
    /// Files that were of use, and what each is.
    found: Vec<(PathBuf, String)>,
    /// Files that were not, and why.
    refused: Vec<(PathBuf, String)>,
}

impl Setup {
    fn of(c: &Collection) -> Setup {
        let v = c.verdict();
        Setup {
            ready: v.ready(),
            nand: v.nand.into(),
            fuses: v.fuses.into(),
            onebl: v.onebl.into(),
            security_value: v.security_value.into(),
            warnings: v.warnings,
            found: c.found.clone(),
            refused: c.refused.clone(),
        }
    }
}

fn add(files: &Files, paths: &[PathBuf]) -> Setup {
    let mut c = lock(&files.0);
    c.refused.clear();
    paths.iter().for_each(|p| c.add(p));
    Setup::of(&c)
}

/// What the user's folder has already.
fn gather(home: &Path) -> Collection {
    let mut c = Collection::default();
    let has = BootConfig::in_folder(home);
    if has.complete() {
        [&has.nand, &has.keys, &has.fuses].into_iter().for_each(|p| c.add(p));
        c.settle();
    } else if home.is_dir() {
        // Whatever the user has put there by hand.
        c.add(home);
    }
    c
}

/// Start over with what is in the user's folder.
#[tauri::command(async)]
pub fn console_files(home: State<'_, Home>, files: State<'_, Files>) -> Setup {
    let mut c = lock(&files.0);
    *c = gather(&home.0);
    Setup::of(&c)
}

#[tauri::command(async)]
pub fn add_files(files: State<'_, Files>, paths: Vec<PathBuf>) -> Setup {
    add(&files, &paths)
}

/// Let the user choose a folder, or files. They may choose nothing.
#[tauri::command(async)]
pub fn pick_files(app: AppHandle, window: tauri::Window, files: State<'_, Files>, folder: bool) -> Option<Setup> {
    let dialog = app.dialog().file().set_parent(&window);
    let picked = if folder {
        dialog.set_title("Folder with your console's files").blocking_pick_folder().map(|f| vec![f])
    } else {
        dialog.set_title("Your console's files").blocking_pick_files()
    };
    let paths: Vec<PathBuf> = picked?.into_iter().filter_map(|f| f.into_path().ok()).collect();
    Some(add(&files, &paths))
}

/// Take in a key the user typed. Tells what it is.
#[tauri::command(async)]
pub fn type_key(files: State<'_, Files>, text: String) -> Result<(String, Setup), String> {
    let mut c = lock(&files.0);
    let what = c.typed(&text)?;
    Ok((what, Setup::of(&c)))
}

/// Keep copies in the user's folder, for the console to start from. Tells what
/// went wrong after that.
#[tauri::command(async)]
pub fn use_files(home: State<'_, Home>, files: State<'_, Files>) -> Result<Option<String>, String> {
    let mut c = lock(&files.0);
    c.store(&c.verdict(), &home.0)?;
    // The keys and the backup need not stay in memory.
    *c = Collection::default();
    Ok(drives::make_first(&home.0).err())
}
