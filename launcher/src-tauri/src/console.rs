//! The console's program, while it runs.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::Serialize;
use tauri::{AppHandle, Emitter};

/// Told to the page when the console goes on or off. With it goes what the
/// console said last, if it broke down.
const CHANGED: &str = "console";
const LAST_WORDS: usize = 2000;

#[derive(Clone, Serialize)]
pub struct Running {
    disc: Option<PathBuf>,
}

#[derive(Clone, Default)]
pub struct Console(Arc<Mutex<Option<Running>>>);

/// The program: next to this one, or where the project builds it.
fn program() -> Result<PathBuf, String> {
    let name = format!("xe-view{}", std::env::consts::EXE_SUFFIX);
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let beside = me.parent().map(|d| d.join(&name));
    let built = me.ancestors().skip(2).map(|d| d.join("target/release").join(&name));
    beside.into_iter().chain(built).find(|p| p.is_file()).ok_or_else(|| format!("{name} is missing. It belongs next to the launcher."))
}

pub fn command(home: &Path) -> Result<Command, String> {
    let mut c = Command::new(program()?);
    c.arg("--user").arg(home);
    Ok(c)
}

impl Console {
    fn lock(&self) -> MutexGuard<'_, Option<Running>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn running(&self) -> Option<Running> {
        self.lock().clone()
    }

    pub fn start(&self, app: AppHandle, home: &Path, disc: Option<PathBuf>) -> Result<(), String> {
        let mut running = self.lock();
        if running.is_some() {
            return Err("The console is on already. Turn it off to start another game.".into());
        }
        let mut c = command(home)?;
        c.arg("--console").stderr(Stdio::piped());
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
            *me.lock() = None;
            let _ = app.emit(CHANGED, (!well).then(|| String::from_utf8_lossy(&said).trim().to_string()));
        });
        Ok(())
    }
}
