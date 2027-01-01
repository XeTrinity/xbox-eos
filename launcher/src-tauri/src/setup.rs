//! Turning the user's files into a console. The keys stay on this side: the
//! page is only told what was found and whether it fits.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::Serialize;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use xe_boot::about::About;
use xe_boot::settings::Settings;
use xe_boot::setup::{self, Collection};
use xe_boot::{BootConfig, consoles, drives, flash};

use crate::console::Console;
use crate::{Home, lock};

/// The console with a NAND dump, whether or not it is the one to start.
pub fn own_console(home: &Path) -> BootConfig {
    BootConfig::chosen(home, &Settings { update: None, ..Settings::load(home).0 })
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
    let news = console.while_off(|| consoles::keep(home, &b.all, &v))?;
    if !BootConfig::chosen(home, &Settings::load(home).0).complete() {
        Settings::change(home, |s| s.update = None)?;
    }
    let refused = std::mem::take(&mut b.all.refused);
    *b = Brought { all: Collection::of_home(home), unsaved: false };
    b.all.refused = refused;
    Ok(Taken { setup: Setup::of(&b, home), saved: Some(news), trouble: drives::make_first(home).err() })
}

type Stamps = Vec<(PathBuf, Option<SystemTime>)>;

/// What is known about the consoles, by their NAND dumps. The files of one are looked at
/// once for as long as they stay the same, and so does what consoles change themselves,
/// as with a system update.
#[derive(Default)]
pub struct Known(Mutex<HashMap<PathBuf, (Stamps, Option<About>)>>);

impl Known {
    /// The console the user has chosen.
    fn about(&self, home: &Path) -> Option<About> {
        self.about_one(home, &Settings::load(home).0)
    }

    fn about_one(&self, home: &Path, s: &Settings) -> Option<About> {
        let b = BootConfig::chosen(home, s);
        if let Some(dashboard) = s.update {
            return b.complete().then(|| About::of_update(dashboard));
        }
        let beside = std::fs::read_dir(home).into_iter().flatten().flatten().map(|e| e.path());
        let kept = beside.filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("console-settings-")));
        let files: Stamps = [b.nand.clone(), b.keys.clone(), b.fuses.clone()]
            .into_iter()
            .chain(kept)
            .map(|p| {
                let changed = p.metadata().and_then(|m| m.modified()).ok();
                (p, changed)
            })
            .collect();
        let mut known = lock(&self.0);
        match known.get(&b.nand) {
            Some((then, about)) if *then == files => about.clone(),
            _ => {
                let about = About::of_files(&b);
                known.insert(b.nand, (files, about.clone()));
                about
            }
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

#[derive(Serialize)]
pub struct Own {
    id: String,
    name: Option<String>,
    about: Option<About>,
    /// Whether it is the one to start, if the console does not start from an update.
    chosen: bool,
}

#[tauri::command(async)]
pub fn own_consoles(home: State<'_, Home>, known: State<'_, Known>) -> Vec<Own> {
    let s = Settings::load(&home.0).0;
    let now = consoles::current(&home.0, &s);
    let all = consoles::list(&home.0, &s).into_iter().map(|o| {
        let about = known.about_one(&home.0, &Settings { update: None, console: o.id.clone(), ..s.clone() });
        Own { about, chosen: o.id == now, id: o.id, name: o.name }
    });
    all.collect()
}

/// Start from this one. Tells what is wrong with its hard drive, if anything is.
#[tauri::command(async)]
pub fn use_console(
    home: State<'_, Home>,
    console: State<'_, Console>,
    files: State<'_, Files>,
    id: String,
) -> Result<Option<String>, String> {
    let mut b = lock(&files.0);
    console.while_off(|| consoles::choose(&home.0, &id))?;
    // What is brought next is for this one.
    *b = Brought { all: Collection::of_home(&home.0), unsaved: false };
    drop(b);
    Ok(drives::make_first(&home.0).err())
}

#[tauri::command(async)]
pub fn rename_console(home: State<'_, Home>, id: String, name: String) -> Result<(), String> {
    consoles::rename(&home.0, &id, &name)
}

/// Bring the files of one more console, beside those that are here.
#[tauri::command(async)]
pub fn new_console(home: State<'_, Home>, files: State<'_, Files>) -> Setup {
    let mut b = lock(&files.0);
    *b = Brought { all: Collection::for_another(&home.0), unsaved: true };
    Setup::of(&b, &home.0)
}

/// Without an id it is the one in use.
#[tauri::command(async)]
pub fn unlink_console(
    home: State<'_, Home>,
    console: State<'_, Console>,
    files: State<'_, Files>,
    id: Option<String>,
) -> Result<Setup, String> {
    console.while_off(|| {
        let id = id.unwrap_or_else(|| consoles::current(&home.0, &Settings::load(&home.0).0).into());
        consoles::remove(&home.0, &id)
    })?;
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
