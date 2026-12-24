//! The console's process, while it runs.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::drives::Drives;
use crate::{Home, lock};

/// Told to the page when the console goes on or off. With it goes what the
/// console said last, if it broke down.
const CHANGED: &str = "console";
const LAST_WORDS: usize = 2000;

/// First on the command line, it makes this program the console's window. A process
/// of its own keeps the launcher going if the console breaks down.
pub const ARGUMENT: &str = "--console";

#[derive(Clone, Serialize)]
pub struct Running {
    disc: Option<PathBuf>,
}

#[derive(Clone, Default)]
pub struct Console(Arc<Mutex<Option<Running>>>);

impl Console {
    pub fn on(&self) -> bool {
        lock(&self.0).is_some()
    }

    /// Do something that no console may come in between of.
    pub fn while_off<T>(&self, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let running = lock(&self.0);
        if running.is_some() {
            return Err("Turn the console off first.".into());
        }
        work()
    }

    fn start(&self, app: AppHandle, home: &Path, disc: Option<PathBuf>) -> Result<(), String> {
        let mut running = lock(&self.0);
        if running.is_some() {
            return Err("The console is on already. Turn it off to start another game.".into());
        }
        let mut c = Command::new(std::env::current_exe().map_err(|e| e.to_string())?);
        c.arg(ARGUMENT).arg("--user").arg(home).stderr(Stdio::piped());
        if let Some(d) = &disc {
            c.arg("--disc").arg(d);
        }
        let mut child = c.spawn().map_err(|e| format!("The console could not be started: {e}"))?;
        *running = Some(Running { disc });
        drop(running);
        let _ = app.emit(CHANGED, None::<String>);

        let me = self.clone();
        std::thread::spawn(move || {
            let mut said = Vec::new();
            if let Some(mut err) = child.stderr.take() {
                let mut part = [0; 1024];
                while let Ok(n @ 1..) = err.read(&mut part) {
                    said.extend(&part[..n]);
                    said.drain(..said.len().saturating_sub(LAST_WORDS));
                }
            }
            let well = child.wait().is_ok_and(|s| s.success());
            *lock(&me.0) = None;
            let _ = app.emit(CHANGED, (!well).then(|| String::from_utf8_lossy(&said).trim().to_string()));
        });
        Ok(())
    }
}

/// Start the console, with a disc or without.
#[tauri::command(async)]
pub fn play(
    app: AppHandle,
    home: State<'_, Home>,
    console: State<'_, Console>,
    drives: State<'_, Drives>,
    disc: Option<PathBuf>,
) -> Result<(), String> {
    if drives.busy() {
        return Err("Wait until the work on the hard drive is done.".into());
    }
    // The console cannot open its drive while this program has it open. Once the
    // console is on, nothing here touches that drive.
    let _looking = lock(&drives.looking);
    console.start(app, &home.0, disc)
}

/// The disc the console was started with, if it is on.
#[tauri::command]
pub fn running(console: State<'_, Console>) -> Option<Running> {
    lock(&console.0).clone()
}
