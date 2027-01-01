//! What the user has chosen.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use xe_boot::controls::{self, BUTTONS, CONTROLS, Control};
use xe_boot::options::{self, Choices, Options};
use xe_boot::region::Region;
use xe_boot::settings::{Accent, Mouse, Settings, View};
use xe_boot::{BootConfig, cache, drives, shelf};

use crate::console::Console;
use crate::setup::own_console;
use crate::{Home, lock};

/// What was wrong with the settings when the launcher started, until it is told.
/// Whoever loads them first finds out, so that is done before anything else.
pub struct Trouble(Mutex<Option<String>>);

impl Trouble {
    pub fn look(home: &Path) -> Trouble {
        Trouble(Mutex::new(Settings::load(home).1))
    }
}

#[derive(Serialize)]
pub struct Preferences {
    #[serde(flatten)]
    settings: Settings,
    /// For text on the accent colour.
    on_accent: Accent,
    home: PathBuf,
    drives_folder: PathBuf,
    /// How much is kept to load faster, in bytes.
    cache: u64,
    /// Whether the console's files are there.
    ready: bool,
    /// Whether there is one with a NAND dump, in use or not.
    own_console: bool,
    trouble: Option<String>,
}

/// What the page may change by itself.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Change {
    accent: Option<Accent>,
    view: Option<View>,
    volume: Option<f32>,
    mute: Option<bool>,
    fullscreen: Option<bool>,
    fast_drives: Option<bool>,
    region: Option<Region>,
    mouse: Option<Mouse>,
}

fn set<T>(to: &mut T, from: Option<T>) {
    if let Some(v) = from {
        *to = v;
    }
}

#[tauri::command]
pub fn preferences(home: State<'_, Home>, trouble: State<'_, Trouble>) -> Preferences {
    let (settings, _) = Settings::load(&home.0);
    let files = BootConfig::chosen(&home.0, &settings);
    Preferences {
        on_accent: settings.accent.text(),
        ready: files.complete(),
        own_console: own_console(&home.0).complete(),
        settings,
        home: home.0.clone(),
        drives_folder: drives::usual_folder(&home.0),
        cache: cache::bytes(&home.0),
        trouble: lock(&trouble.0).take(),
    }
}

#[tauri::command]
pub fn change_settings(home: State<'_, Home>, change: Change) -> Result<(), String> {
    let change = |s: &mut Settings| {
        set(&mut s.accent, change.accent);
        set(&mut s.view, change.view);
        set(&mut s.volume, change.volume.map(|v| v.clamp(0.0, 1.0)));
        set(&mut s.mute, change.mute);
        set(&mut s.fullscreen, change.fullscreen);
        set(&mut s.fast_drives, change.fast_drives);
        set(&mut s.region, change.region);
        set(&mut s.mouse, change.mouse);
    };
    Settings::change(&home.0, change).map(drop)
}

#[derive(Serialize)]
pub struct ConsoleOptions {
    now: Options,
    choices: Choices,
}

/// What the user can set in the dashboard as well. None without a console.
#[tauri::command(async)]
pub fn console_options(home: State<'_, Home>) -> Result<Option<ConsoleOptions>, String> {
    let files = BootConfig::chosen(&home.0, &Settings::load(&home.0).0);
    if !files.complete() {
        return Ok(None);
    }
    options::read(&files).map(|now| Some(ConsoleOptions { now, choices: options::choices() }))
}

/// Only while the console is off: it would write its own over them.
#[tauri::command(async)]
pub fn change_console_options(home: State<'_, Home>, console: State<'_, Console>, change: options::Change) -> Result<(), String> {
    console.while_off(|| options::change(&BootConfig::chosen(&home.0, &Settings::load(&home.0).0), &change))
}

/// Let the user choose one more folder with disc images.
#[tauri::command(async)]
pub fn add_folder(app: AppHandle, window: tauri::Window, home: State<'_, Home>) -> Result<(), String> {
    let picked = app.dialog().file().set_parent(&window).set_title("Folder with disc images").blocking_pick_folder();
    let Some(folder) = picked else { return Ok(()) };
    let folder = folder.into_path().map_err(|e| e.to_string())?;
    Settings::change(&home.0, |s| s.add_folders(vec![folder])).map(drop)
}

/// Take a folder off the list. Nothing in it is touched.
#[tauri::command]
pub fn remove_folder(home: State<'_, Home>, path: PathBuf) -> Result<(), String> {
    Settings::change(&home.0, |s| s.folders.retain(|f| *f != path)).map(drop)
}

#[tauri::command(async)]
pub fn open_licenses(home: State<'_, Home>) -> Result<(), String> {
    let others = include_str!("../../../THIRD-PARTY-LICENSES.txt");
    // The AppImage is not in the download for other systems.
    let appimage = others.find("\nTHE APPIMAGE FOR LINUX").filter(|_| !cfg!(target_os = "linux"));
    let others = &others[..appimage.unwrap_or(others.len())];
    let file = home.0.join("licenses.txt");
    std::fs::create_dir_all(&home.0)
        .and_then(|()| std::fs::write(&file, [include_str!("../../../LICENSE"), "\n\n", others].concat()))
        .map_err(|e| format!("{}: {e}", file.display()))?;
    shelf::open(&file);
    Ok(())
}

#[tauri::command(async)]
pub fn clear_cache(home: State<'_, Home>, console: State<'_, Console>) -> Result<(), String> {
    console.while_off(|| cache::clear(&home.0).map_err(|e| e.to_string()))
}

#[tauri::command]
pub fn open_home(home: State<'_, Home>) {
    shelf::open(&home.0);
}

#[tauri::command]
pub fn open_game_bar_settings() {
    shelf::open(Path::new("ms-settings:gaming-gamebar"));
}

/// A key or button: its name in the settings, and what to call it.
#[derive(Serialize)]
struct Named {
    name: String,
    label: String,
}

#[derive(Serialize)]
struct Bound {
    id: &'static str,
    name: &'static str,
    keys: Vec<Named>,
    /// None for the sticks, which follow the gamepad's own.
    button: Option<Named>,
}

#[derive(Serialize)]
pub struct Controls {
    controls: Vec<Bound>,
    /// Whether any is not as it was at first.
    changed: bool,
    /// The names of keys by what a web page calls them.
    keys: BTreeMap<String, String>,
    /// The names of a gamepad's buttons in the order web pages have them.
    buttons: Vec<&'static str>,
    game_bar: bool,
}

impl Controls {
    fn of(s: &Settings) -> Controls {
        let key = |k: &str| Named { name: k.into(), label: controls::key_label(k).into() };
        let button = |b: &str| BUTTONS.iter().find(|x| x.0 == b).map(|x| Named { name: x.0.into(), label: x.1.into() });
        let bound = |c: &Control| Bound {
            id: c.id,
            name: c.name,
            keys: c.keys(s).into_iter().map(key).collect(),
            button: c.button(s).and_then(button),
        };
        Controls {
            controls: CONTROLS.iter().map(bound).collect(),
            changed: !(s.keys.is_empty() && s.buttons.is_empty()),
            keys: controls::keys().collect(),
            buttons: BUTTONS.iter().map(|b| b.0).collect(),
            game_bar: cfg!(windows),
        }
    }
}

#[tauri::command]
pub fn controls(home: State<'_, Home>) -> Controls {
    Controls::of(&Settings::load(&home.0).0)
}

fn bind(home: &Path, id: &str, with: impl FnOnce(&Control, &mut Settings) -> Result<(), String>) -> Result<Controls, String> {
    let control = Control::by_id(id).ok_or_else(|| format!("There is no control {id}."))?;
    let mut done = Ok(());
    let s = Settings::change(home, |s| done = with(control, s))?;
    done.map(|()| Controls::of(&s))
}

#[tauri::command]
pub fn bind_key(home: State<'_, Home>, id: String, key: String) -> Result<Controls, String> {
    bind(&home.0, &id, |c, s| c.set_key(s, &key))
}

#[tauri::command]
pub fn bind_button(home: State<'_, Home>, id: String, button: String) -> Result<Controls, String> {
    bind(&home.0, &id, |c, s| c.set_button(s, &button))
}

#[tauri::command]
pub fn reset_controls(home: State<'_, Home>) -> Result<Controls, String> {
    let s = Settings::change(&home.0, |s| {
        s.keys.clear();
        s.buttons.clear();
    })?;
    Ok(Controls::of(&s))
}
