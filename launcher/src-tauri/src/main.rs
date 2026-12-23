//! The launcher: the user's games in a web view. The console itself is another
//! program, `xe-view`, which this one starts in a window of its own.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod console;

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use tauri::http::{Response, header};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;
use xe_boot::BootConfig;
use xe_boot::games::Kind;
use xe_boot::settings::{Accent, Settings, View};
use xe_boot::shelf::{self, Shelf};

use console::Console;

/// The folder with the user's settings and their console's files.
pub struct Home(PathBuf);

/// The games' pictures by a number that stands for what is in them, for the
/// page to load as `picture` addresses.
#[derive(Default)]
struct Pictures(Mutex<HashMap<String, Vec<u8>>>);

#[derive(Serialize)]
struct Game {
    path: PathBuf,
    title: String,
    bytes: u64,
    disc: Option<[u8; 2]>,
    kind: &'static str,
    /// Why it cannot be started.
    trouble: Option<String>,
    /// Its number in [`Pictures`].
    picture: Option<String>,
    /// Whether the user has chosen the picture. A game's own is a small icon.
    covered: bool,
}

#[derive(Serialize)]
struct Library {
    /// Whether the console's files are there.
    ready: bool,
    accent: Accent,
    on_accent: Accent,
    view: View,
    games: Vec<Game>,
}

fn has_console(home: &Path) -> bool {
    let b = BootConfig::in_folder(home);
    b.nand.exists() && b.keys.exists() && b.fuses.exists()
}

#[tauri::command(async)]
fn library(home: State<'_, Home>, pictures: State<'_, Pictures>) -> Library {
    let home = &home.0;
    let (settings, _) = Settings::load(home);
    let mut shown = HashMap::new();
    let games = Shelf::look(home, &settings.folders).entries.into_iter().map(|e| {
        let covered = shelf::cover_file(home, &e).exists();
        let picture = shelf::picture(home, &e).map(|png| {
            let mut h = DefaultHasher::new();
            png.hash(&mut h);
            let id = format!("{:016x}", h.finish());
            shown.insert(id.clone(), png);
            id
        });
        let (kind, trouble) = match e.kind {
            Kind::Game => ("game", None),
            Kind::Data => ("data", None),
            Kind::Unplayable(why) => ("unplayable", Some(why)),
        };
        Game { path: e.path, title: e.title, bytes: e.bytes, disc: e.disc, kind, trouble, picture, covered }
    });
    let games = games.collect();
    *pictures.0.lock().unwrap_or_else(PoisonError::into_inner) = shown;
    Library { ready: has_console(home), accent: settings.accent, on_accent: settings.accent.text(), view: settings.view, games }
}

#[tauri::command]
fn set_view(home: State<'_, Home>, view: View) -> Result<(), String> {
    Settings::change(&home.0, |s| s.view = view).map(drop)
}

/// `png` is in base64. Without one the game gets its own picture back.
#[tauri::command(async)]
fn set_cover(home: State<'_, Home>, path: PathBuf, png: Option<String>) -> Result<(), String> {
    let png = png.map(|p| STANDARD.decode(p)).transpose().map_err(|e| e.to_string())?;
    let mut shelf = Shelf::empty(&home.0);
    shelf.add(&path);
    let game = shelf.entry(&path).ok_or("The game is not there any more.")?;
    shelf::set_cover(&home.0, game, png.as_deref())
}

/// Let the user choose one more folder with disc images.
#[tauri::command(async)]
fn add_folder(app: AppHandle, window: tauri::Window, home: State<'_, Home>) -> Result<(), String> {
    let picked = app.dialog().file().set_parent(&window).set_title("Folder with disc images").blocking_pick_folder();
    let Some(folder) = picked else { return Ok(()) };
    let folder = folder.into_path().map_err(|e| e.to_string())?;
    Settings::change(&home.0, |s| s.add_folders(vec![folder])).map(drop)
}

/// Start the console, with a disc or without.
#[tauri::command]
fn play(app: AppHandle, home: State<'_, Home>, console: State<'_, Console>, disc: Option<PathBuf>) -> Result<(), String> {
    console.start(app, &home.0, disc)
}

/// The disc the console was started with, if it is on.
#[tauri::command]
fn running(console: State<'_, Console>) -> Option<console::Running> {
    console.running()
}

#[tauri::command]
fn reveal(path: PathBuf) {
    shelf::reveal(&path);
}

/// Open a page that is not here yet in the program that has it. It may change
/// what the library shows, so the page is told when it closes.
#[tauri::command]
fn open_page(app: AppHandle, home: State<'_, Home>, page: String) -> Result<(), String> {
    let mut child = console::command(&home.0)?.args(["--page", &page]).spawn().map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        let _ = child.wait();
        let _ = app.emit("page-closed", ());
    });
    Ok(())
}

fn main() {
    let mut args = std::env::args_os().skip(1);
    let user = args.next().filter(|a| a == "--user").and_then(|_| args.next());
    let home = user.map_or_else(xe_boot::settings::home, PathBuf::from);
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(Home(home))
        .manage(Console::default())
        .manage(Pictures::default())
        .register_uri_scheme_protocol("picture", |ctx, request| {
            let pictures = ctx.app_handle().state::<Pictures>();
            let found = pictures.0.lock().unwrap_or_else(PoisonError::into_inner).get(request.uri().path().trim_start_matches('/')).cloned();
            let status = if found.is_some() { 200 } else { 404 };
            let answer = Response::builder().status(status).header(header::CONTENT_TYPE, "image/png");
            answer.header(header::CACHE_CONTROL, "max-age=31536000, immutable").body(found.unwrap_or_default()).unwrap()
        })
        .invoke_handler(tauri::generate_handler![library, set_view, set_cover, add_folder, play, running, reveal, open_page])
        .run(tauri::generate_context!())
        .expect("the launcher's window could not be opened");
}
