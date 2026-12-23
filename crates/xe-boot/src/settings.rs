//! What the user has chosen, and the folder where it is kept together with
//! their console's files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const FILE: &str = "settings.toml";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub volume: f32,
    pub mute: bool,
    /// Draw without the graphics card.
    pub software: bool,
    /// Run the console's six CPU threads on several of the computer's.
    pub parallel: bool,
    /// Stop at the first access to hardware that is not emulated.
    pub strict: bool,
    pub fullscreen: bool,
    /// Folders with disc images, besides the user's own.
    pub folders: Vec<PathBuf>,
    /// The attached hard drive, relative to the user's folder if it is in it.
    pub drive: Option<PathBuf>,
    /// Hard drives that are in neither the user's folder nor its `drives`.
    pub drives: Vec<PathBuf>,
    /// Which keys, and which buttons of a gamepad, stand for each control, for
    /// those that were changed.
    pub keys: BTreeMap<String, Vec<String>>,
    pub buttons: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            volume: 0.7,
            mute: false,
            software: false,
            parallel: true,
            strict: false,
            fullscreen: false,
            folders: Vec::new(),
            drive: None,
            drives: Vec::new(),
            keys: BTreeMap::new(),
            buttons: BTreeMap::new(),
        }
    }
}

impl Settings {
    /// The settings in `home`. A file that cannot be understood is put aside,
    /// so that the next change does not wipe it out.
    pub fn load(home: &Path) -> (Self, Option<String>) {
        let path = home.join(FILE);
        let Ok(text) = std::fs::read_to_string(&path) else {
            // Where the drive was before there were settings.
            let old = Path::new("hdd.img");
            let drive = home.join(old).exists().then(|| old.into());
            return (Settings { drive, ..Default::default() }, None);
        };
        match toml::from_str(&text) {
            Ok(s) => (s, None),
            Err(e) => {
                let aside = home.join("settings-unreadable.toml");
                let _ = std::fs::rename(&path, &aside);
                let what = format!("The settings could not be read and start afresh. The old file is {}. {}", aside.display(), e.message());
                (Default::default(), Some(what))
            }
        }
    }

    /// Change what is kept in `home` now. Another program of ours may have
    /// changed it since this one read it.
    pub fn change(home: &Path, with: impl FnOnce(&mut Self)) -> Result<Self, String> {
        let (mut s, _) = Self::load(home);
        with(&mut s);
        s.save(home).map(|()| s)
    }

    pub fn add_folders(&mut self, folders: Vec<PathBuf>) {
        self.folders.extend(folders);
        self.folders.sort();
        self.folders.dedup();
    }

    pub fn save(&self, home: &Path) -> Result<(), String> {
        let (path, part) = (home.join(FILE), home.join("settings.toml.part"));
        let text = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(home)
            .and_then(|()| std::fs::write(&part, text))
            .and_then(|()| std::fs::rename(&part, &path))
            .map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// The user's folder: `user` next to the program, which makes it portable, or
/// that of the project the program is built from; otherwise the system's place
/// for a program's data.
pub fn home() -> PathBuf {
    let program = std::env::current_exe().ok();
    let beside = program.as_deref().and_then(Path::parent).map(|d| d.join("user")).filter(|d| d.is_dir());
    // Any folder above may have one called `user` that is not about this.
    let ours = |d: &Path| d.join("user/keys.toml").exists() || d.join("Cargo.toml").exists() && d.join("user").is_dir();
    let here = std::env::current_dir().ok();
    let above = program.iter().flat_map(|p| p.ancestors().skip(2).take(5));
    let project = || here.as_deref().into_iter().chain(above).find(|d| ours(d)).map(|d| d.join("user"));
    beside.or_else(project).unwrap_or_else(|| dirs::data_local_dir().unwrap_or_else(|| ".".into()).join("xbox-eos"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_and_unreadable_ones_are_kept() {
        let home = std::env::temp_dir().join(format!("xe-view-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let s = Settings {
            volume: 0.25,
            folders: vec!["D:/Games".into()],
            drive: Some("drive.img".into()),
            keys: [("a".into(), vec!["Space".into()])].into(),
            ..Default::default()
        };
        s.save(&home).unwrap();
        assert_eq!(Settings::load(&home), (s, None));

        std::fs::write(home.join(FILE), "volume = 0.5\nfrom_a_later_version = 1\n").unwrap();
        assert_eq!(Settings::load(&home).0.volume, 0.5);

        std::fs::write(home.join(FILE), "volume = [").unwrap();
        assert!(Settings::load(&home).1.is_some());
        assert_eq!(std::fs::read_to_string(home.join("settings-unreadable.toml")).unwrap(), "volume = [");
        std::fs::remove_dir_all(&home).unwrap();
    }
}
