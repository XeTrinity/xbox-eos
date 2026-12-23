//! What the user has chosen, and the folder where it is kept together with
//! their console's files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const FILE: &str = "settings.toml";

/// The colour of what can be pressed or is chosen, `#rrggbb` in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Accent(pub [u8; 3]);

impl Accent {
    pub const ALL: [(&str, Accent); 8] = [
        ("Blue", Accent([0x52, 0xA8, 0xFF])),
        ("Violet", Accent([0xA7, 0x8B, 0xFA])),
        ("Pink", Accent([0xF4, 0x72, 0xB6])),
        ("Red", Accent([0xFF, 0x6B, 0x6B])),
        ("Orange", Accent([0xFF, 0x98, 0x4A])),
        ("Green", Accent([0x5C, 0xCB, 0x74])),
        ("Teal", Accent([0x2D, 0xD4, 0xBF])),
        ("White", Accent([0xED, 0xED, 0xED])),
    ];

    /// The colour for text on it: near black or white, whichever stands out
    /// more.
    pub fn text(self) -> Accent {
        let linear = self.0.map(|c| f32::from(c) / 255.0).map(|c| if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) });
        let light = 0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2];
        Accent(if light > 0.18 { [0x0A; 3] } else { [0xFF; 3] })
    }
}

impl Default for Accent {
    fn default() -> Self {
        Self::ALL[0].1
    }
}

impl From<Accent> for String {
    fn from(Accent([r, g, b]): Accent) -> String {
        format!("#{r:02x}{g:02x}{b:02x}")
    }
}

impl TryFrom<String> for Accent {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        let digits = s.strip_prefix('#').filter(|d| d.len() == 6 && d.bytes().all(|b| b.is_ascii_hexdigit()));
        let n = digits.and_then(|d| u32::from_str_radix(d, 16).ok()).ok_or_else(|| format!("{s} is not a colour like #52a8ff"))?;
        Ok(Accent([(n >> 16) as u8, (n >> 8) as u8, n as u8]))
    }
}

/// How the launcher shows the games.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum View {
    #[default]
    Cards,
    Covers,
    List,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub accent: Accent,
    pub view: View,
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
            accent: Accent::default(),
            view: View::default(),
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
            accent: Accent([1, 0xA2, 0xFF]),
            view: View::Covers,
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
