//! The user's games.

use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use tauri::http::{Request, Response, header};
use tauri::{AppHandle, Manager, State};
use xe_boot::games::Kind;
use xe_boot::settings::Settings;
use xe_boot::shelf::{self, Shelf};

use crate::console::Console;
use crate::{Home, lock};

/// The games' pictures by a number that stands for what is in them, for the
/// page to load as `picture` addresses.
#[derive(Default)]
pub struct Pictures(Mutex<HashMap<String, Vec<u8>>>);

#[derive(Serialize)]
pub struct Game {
    path: PathBuf,
    title: String,
    bytes: u64,
    disc: Option<[u8; 2]>,
    kind: &'static str,
    /// Why it cannot be started.
    trouble: Option<String>,
    download: bool,
    /// Its number in [`Pictures`].
    picture: Option<String>,
    /// Whether the user has chosen the picture. A game's own is a small icon.
    covered: bool,
}

pub fn serve(app: &AppHandle, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let found = lock(&app.state::<Pictures>().0).get(request.uri().path().trim_start_matches('/')).cloned();
    let status = if found.is_some() { 200 } else { 404 };
    let answer = Response::builder().status(status).header(header::CONTENT_TYPE, "image/png");
    answer.header(header::CACHE_CONTROL, "max-age=31536000, immutable").body(found.unwrap_or_default()).unwrap()
}

#[tauri::command(async)]
pub fn library(home: State<'_, Home>, pictures: State<'_, Pictures>) -> Vec<Game> {
    let home = &home.0;
    let mut shown = HashMap::new();
    let games = Shelf::look(home, &Settings::load(home).0.folders).entries.into_iter().map(|e| {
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
        Game { path: e.path, title: e.title, bytes: e.bytes, disc: e.disc, kind, trouble, download: e.download, picture, covered }
    });
    let games = games.collect();
    *lock(&pictures.0) = shown;
    games
}

/// Look into games that nobody has looked into yet, for their names and pictures. Returns
/// after a while whether there are new ones, and then there may be more. Not while the
/// console is on, which reads from the same discs.
#[tauri::command(async)]
pub fn look_inside(home: State<'_, Home>, console: State<'_, Console>) -> Result<bool, String> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = lock(&ONE_AT_A_TIME);
    let mut shelf = Shelf::look(&home.0, &Settings::load(&home.0).0.folders);
    shelf.look_inside(&home.0, Duration::from_secs(2), || !console.on())
}

/// `png` is in base64. Without one the game gets its own picture back.
#[tauri::command(async)]
pub fn set_cover(home: State<'_, Home>, path: PathBuf, png: Option<String>) -> Result<(), String> {
    let png = png.map(|p| STANDARD.decode(p)).transpose().map_err(|e| e.to_string())?;
    let mut shelf = Shelf::empty(&home.0);
    shelf.add(&home.0, &Settings::load(&home.0).0.folders, &path);
    let game = shelf.entry(&path).ok_or("The game is not there any more.")?;
    shelf::set_cover(&home.0, game, png.as_deref())
}

/// Show a file in the system's file manager.
#[tauri::command]
pub fn reveal(path: PathBuf) {
    shelf::reveal(&path);
}
