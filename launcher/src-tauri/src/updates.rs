//! Microsoft's system updates: downloading them, and starting the console from one
//! instead of the user's NAND files.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex, TryLockError};
use std::time::{Duration, Instant};

use rustls::crypto::aws_lc_rs;
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use xe_boot::settings::Settings;
use xe_boot::updates::{self, OFFERS, Version};
use xe_boot::{BootConfig, drives, versions};

use crate::Home;
use crate::console::Console;
use crate::drives::Progress;

/// How long the server may say nothing.
const PATIENCE: Duration = Duration::from_secs(20);

#[derive(Default)]
pub struct Download {
    /// Held while there is one.
    going: Mutex<()>,
    stop: AtomicBool,
}

#[derive(Serialize)]
pub struct Updates {
    versions: Vec<Version>,
    /// The dashboard of the one the console starts from, if it does.
    used: Option<u16>,
    /// Whether the console the user has chosen can be started.
    ready: bool,
}

#[tauri::command(async)]
pub fn updates(home: State<'_, Home>) -> Updates {
    let s = Settings::load(&home.0).0;
    Updates { versions: updates::list(&home.0), used: s.update, ready: BootConfig::chosen(&home.0, &s).complete() }
}

/// What to tell the user before they start this dashboard, or with none this console of
/// their own, or the one in use.
#[tauri::command(async)]
pub fn update_warnings(home: State<'_, Home>, dashboard: Option<u16>, console: Option<String>) -> Vec<String> {
    let s = Settings::load(&home.0).0;
    versions::warnings(&home.0, &Settings { update: dashboard, console: console.unwrap_or_else(|| s.console.clone()), ..s })
}

fn request(address: &str) -> Result<impl Read + use<>, String> {
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::PlatformVerifier)
        .unversioned_rustls_crypto_provider(Arc::new(aws_lc_rs::default_provider()));
    let agent = ureq::Agent::config_builder()
        .https_only(true)
        .tls_config(tls.build())
        .timeout_connect(Some(PATIENCE))
        .timeout_recv_response(Some(PATIENCE))
        .timeout_per_read(Some(PATIENCE));
    match agent.build().new_agent().get(address).call() {
        Ok(answer) => Ok(answer.into_body().into_reader()),
        Err(ureq::Error::StatusCode(code)) => Err(format!("Microsoft's server does not give out this file any more (it answered {code}).")),
        Err(e) => Err(format!("Microsoft's server could not be reached. Check your internet connection. ({e})")),
    }
}

/// Download an update from Microsoft. False if the user stopped it.
#[tauri::command(async)]
pub fn download_update(
    home: State<'_, Home>,
    download: State<'_, Download>,
    dashboard: u16,
    progress: Channel<Progress>,
) -> Result<bool, String> {
    let _going = match download.going.try_lock() {
        Err(TryLockError::WouldBlock) => return Err("Another download is still going.".into()),
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Ok(g) => g,
    };
    download.stop.store(false, SeqCst);
    let offer = OFFERS.iter().find(|o| o.dashboard == dashboard).ok_or("Microsoft does not have this update for download.")?;
    let tell = |done| progress.send(Progress { done, all: offer.bytes });
    let _ = tell(0);
    let body = request(&offer.address())?;
    let mut told = Instant::now();
    let whole = updates::receive(&home.0, offer, body, &download.stop, |done| {
        if told.elapsed() > Duration::from_millis(100) {
            told = Instant::now();
            let _ = tell(done);
        }
    });
    whole.map_err(|e| format!("It could not be downloaded: {e}. Try again."))
}

#[tauri::command]
pub fn stop_download(download: State<'_, Download>) {
    download.stop.store(true, SeqCst);
}

#[tauri::command(async)]
pub fn pick_update(app: AppHandle, window: tauri::Window) -> Option<PathBuf> {
    let dialog = app.dialog().file().set_parent(&window).set_title("Xbox 360 system update");
    // No filter: what a console downloads can be a file without an extension.
    dialog.blocking_pick_file()?.into_path().ok()
}

#[tauri::command(async)]
pub fn is_update(path: PathBuf) -> bool {
    updates::is_update(&path)
}

/// Take in an update the user has. Tells its dashboard.
#[tauri::command(async)]
pub fn add_update(home: State<'_, Home>, path: PathBuf) -> Result<u16, String> {
    updates::add(&home.0, &path)
}

/// Start the console from this update, or without one from the user's NAND
/// files. Tells what is wrong with its hard drive, if anything is.
#[tauri::command(async)]
pub fn use_update(home: State<'_, Home>, console: State<'_, Console>, dashboard: Option<u16>) -> Result<Option<String>, String> {
    console.while_off(|| choose(&home.0, dashboard))?;
    Ok(drives::make_first(&home.0).err())
}

fn choose(home: &Path, dashboard: Option<u16>) -> Result<(), String> {
    Settings::change(home, |s| s.update = dashboard).map(drop)
}

/// The console starts from the user's NAND files if it did from this one.
#[tauri::command(async)]
pub fn delete_update(home: State<'_, Home>, console: State<'_, Console>, dashboard: u16) -> Result<(), String> {
    console.while_off(|| {
        updates::delete(&home.0, dashboard)?;
        if Settings::load(&home.0).0.update == Some(dashboard) { choose(&home.0, None) } else { Ok(()) }
    })
}
