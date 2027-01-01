//! Turning the user's files into a console. The keys stay on this side: the
//! page is only told what was found and whether it fits.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use xe_boot::about::About;
use xe_boot::settings::Settings;
use xe_boot::setup::{self, Collection};
use xe_boot::{BootConfig, drives, flash};

use crate::console::Console;
use crate::{Home, lock};

/// The console with a NAND dump, whether or not it is the one to start.
pub fn own_console(home: &Path) -> BootConfig {
    BootConfig::chosen(home, &Settings { update: None, ..Settings::default() })
}

#[derive(Default)]
pub struct Files(Mutex<Brought>);

#[derive(Default)]
struct Brought {
    all: Collection,
    unsaved: bool,
}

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
    in_place: bool,
    unsaved: bool,
    about: Option<About>,
    nand: Need,
    cpu_key: Need,
    onebl: Need,
    security_value: Need,
    warnings: Vec<String>,
    refused: Vec<(PathBuf, String)>,
}

impl Setup {
    fn of(b: &Brought, home: &Path) -> Setup {
        let c = &b.all;
        let v = c.verdict();
        let files = own_console(home);
        let in_place = !b.unsaved && files.complete();
        Setup {
            ready: v.ready(),
            in_place,
            unsaved: b.unsaved,
            about: if in_place { About::of_files(&files) } else { c.about(&v) },
            nand: v.nand.into(),
            cpu_key: v.cpu_key.into(),
            onebl: v.onebl.into(),
            security_value: v.security_value.into(),
            warnings: v.warnings,
            refused: c.refused.clone(),
        }
    }
}

#[derive(Serialize)]
pub struct Taken {
    setup: Setup,
    /// None if something is still missing, otherwise whether there was any news in them.
    saved: Option<bool>,
    trouble: Option<String>,
}

fn take(home: &Path, console: &Console, files: &Files, bring: impl FnOnce(&mut Collection) -> Result<(), String>) -> Result<Taken, String> {
    // Before anything is taken in: the console has these files open.
    console.while_off(|| Ok(()))?;
    let mut b = lock(&files.0);
    b.all.refused.clear();
    bring(&mut b.all)?;
    b.unsaved = true;
    let v = b.all.verdict();
    if !v.ready() {
        return Ok(Taken { setup: Setup::of(&b, home), saved: None, trouble: None });
    }
    let news = console.while_off(|| b.all.store(&v, home))?;
    if !BootConfig::chosen(home, &Settings::load(home).0).complete() {
        Settings::change(home, |s| s.update = None)?;
    }
    let refused = std::mem::take(&mut b.all.refused);
    *b = Brought { all: Collection::of_home(home), unsaved: false };
    b.all.refused = refused;
    Ok(Taken { setup: Setup::of(&b, home), saved: Some(news), trouble: drives::make_first(home).err() })
}

type Stamps = [(PathBuf, Option<SystemTime>); 4];

/// The console the user has chosen. The files of one with a NAND dump are looked at
/// once for as long as they stay the same. What it changes itself, as with a system
/// update, is in a new file of the folder each time, which the folder's own time tells.
#[derive(Default)]
pub struct Known(Mutex<Option<(Stamps, Option<About>)>>);

impl Known {
    fn about(&self, home: &Path) -> Option<About> {
        let s = Settings::load(home).0;
        let b = BootConfig::chosen(home, &s);
        if let Some(dashboard) = s.update {
            return b.complete().then(|| About::of_update(dashboard));
        }
        let files = [&b.nand, &b.keys, &b.fuses, home].map(|p| {
            let changed = p.metadata().and_then(|m| m.modified()).ok();
            (p.to_path_buf(), changed)
        });
        let mut known = lock(&self.0);
        match &*known {
            Some((then, about)) if *then == files => about.clone(),
            _ => known.insert((files, About::of_files(&b))).1.clone(),
        }
    }

    pub fn dashboard(&self, home: &Path) -> Option<u16> {
        self.about(home)?.dashboard
    }
}

#[tauri::command(async)]
pub fn about_console(home: State<'_, Home>, known: State<'_, Known>) -> Option<About> {
    known.about(&home.0)
}

#[tauri::command(async)]
pub fn unlink_console(home: State<'_, Home>, console: State<'_, Console>, files: State<'_, Files>) -> Result<Setup, String> {
    console.while_off(|| setup::unlink(&home.0))?;
    Ok(console_files(home, files, true))
}

/// Go back to the console as it is in the NAND dump.
#[tauri::command(async)]
pub fn reset_console(home: State<'_, Home>, console: State<'_, Console>) -> Result<(), String> {
    console.while_off(|| flash::forget(&own_console(&home.0)))
}

/// What there is so far: what the user has brought, or with `afresh` only what
/// is in their folder.
#[tauri::command(async)]
pub fn console_files(home: State<'_, Home>, files: State<'_, Files>, afresh: bool) -> Setup {
    let mut b = lock(&files.0);
    if afresh || !b.unsaved {
        *b = Brought { all: Collection::of_home(&home.0), unsaved: false };
    }
    Setup::of(&b, &home.0)
}

#[tauri::command(async)]
pub fn add_files(
    home: State<'_, Home>,
    console: State<'_, Console>,
    files: State<'_, Files>,
    paths: Vec<PathBuf>,
) -> Result<Taken, String> {
    take(&home.0, &console, &files, |c| {
        paths.iter().for_each(|p| c.add(p));
        Ok(())
    })
}

#[tauri::command(async)]
pub fn pick_files(app: AppHandle, window: tauri::Window) -> Vec<PathBuf> {
    let dialog = app.dialog().file().set_parent(&window).set_title("Your Xbox NAND files");
    let picked = dialog.add_filter("Xbox NAND files", &["bin", "txt", "toml", "ini"]).blocking_pick_files();
    picked.unwrap_or_default().into_iter().filter_map(|f| f.into_path().ok()).collect()
}

#[tauri::command(async)]
pub fn type_key(home: State<'_, Home>, console: State<'_, Console>, files: State<'_, Files>, text: String) -> Result<Taken, String> {
    take(&home.0, &console, &files, |c| c.typed(&text).map(drop))
}
