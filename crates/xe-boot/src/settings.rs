//! What the user has chosen, and the folder where it is kept together with
//! their console's files.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::region::Region;

const FILE: &str = "settings.toml";

/// The colour of what can be pressed or is chosen, `#rrggbb` in the file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct Accent(pub [u8; 3]);

impl Accent {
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
        Accent([0x5C, 0xCB, 0x74])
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
        let n = digits.and_then(|d| u32::from_str_radix(d, 16).ok()).ok_or_else(|| format!("{s} is not a colour like #5ccb74"))?;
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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mouse {
    #[default]
    Off,
    /// The selection comes to the pointer.
    Pointer,
    /// Movements push the left stick.
    Stick,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub accent: Accent,
    pub view: View,
    pub volume: f32,
    pub mute: bool,
    pub fullscreen: bool,
    /// Whether the console's drives are quicker than real ones.
    pub fast_drives: bool,
    pub mouse: Mouse,
    /// The dashboard of the system update that the console starts from. Without
    /// one it starts from the user's NAND dump.
    pub update: Option<u16>,
    /// Which of the user's own consoles is in use, by its id in [`crate::consoles`].
    pub console: String,
    /// Whose games such a console plays. The user's own keeps its region.
    pub region: Region,
    /// Folders with disc images, besides the user's own.
    pub folders: Vec<PathBuf>,
    /// The attached hard drive, relative to the user's folder if it is in it.
    pub drive: Option<PathBuf>,
    /// The attached USB drives, in the same way.
    pub usb: Vec<PathBuf>,
    /// Drives that are in neither the user's folder nor its `drives`.
    pub drives: Vec<PathBuf>,
    /// Drives that are in one of those and still not listed.
    pub unlinked: Vec<PathBuf>,
    /// What the user calls their own consoles, by id.
    pub names: BTreeMap<String, String>,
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
            fullscreen: false,
            fast_drives: false,
            mouse: Mouse::default(),
            update: None,
            console: crate::consoles::HOME.into(),
            region: Region::default(),
            folders: Vec::new(),
            drive: None,
            usb: Vec::new(),
            drives: Vec::new(),
            unlinked: Vec::new(),
            names: BTreeMap::new(),
            keys: BTreeMap::new(),
            buttons: BTreeMap::new(),
        }
    }
}

impl Settings {
    /// The settings in `home`, and what went wrong with them.
    pub fn load(home: &Path) -> (Self, Option<String>) {
        Self::read(home).unwrap_or_else(|e| (Default::default(), Some(e)))
    }

    /// A file that cannot be understood is put aside, so that the next change
    /// does not wipe it out. One that cannot be opened is an error.
    fn read(home: &Path) -> Result<(Self, Option<String>), String> {
        let path = home.join(FILE);
        let bytes = match std::fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                // Where the drive was before there were settings.
                let old = Path::new("hdd.img");
                let drive = home.join(old).exists().then(|| old.into());
                return Ok((Settings { drive, ..Default::default() }, None));
            }
            Err(e) => return Err(format!("{} cannot be opened: {e}", path.display())),
        };
        toml::from_slice(&bytes).map(|s| (s, None)).or_else(|e| {
            let aside = home.join("settings-unreadable.toml");
            std::fs::rename(&path, &aside).map_err(|e| format!("{} cannot be read, nor put aside: {e}", path.display()))?;
            let what = format!("The settings could not be read and start afresh. The old file is {}. {}", aside.display(), e.message());
            Ok((Default::default(), Some(what)))
        })
    }

    /// Change what is kept in `home` now. Another program of ours may have
    /// changed it since this one read it.
    pub fn change(home: &Path, with: impl FnOnce(&mut Self)) -> Result<Self, String> {
        static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
        let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
        let (mut s, _) = Self::read(home)?;
        with(&mut s);
        s.save(home).map(|()| s)
    }

    pub fn add_folders(&mut self, folders: Vec<PathBuf>) {
        self.folders.extend(folders);
        self.folders.sort();
        self.folders.dedup();
    }

    /// The system update that the console starts from.
    pub fn update(&self, home: &Path) -> Option<PathBuf> {
        self.update.map(|dashboard| crate::updates::file(home, dashboard))
    }

    /// The hard drive in the console.
    pub fn attached(&self, home: &Path) -> Option<PathBuf> {
        self.drive.as_ref().map(|d| home.join(d))
    }

    /// Put this hard drive into the console, or none.
    pub fn attach(&mut self, home: &Path, drive: Option<&Path>) {
        self.drive = drive.map(|d| within(home, d));
    }

    pub fn usb(&self, home: &Path) -> Vec<PathBuf> {
        self.usb.iter().map(|d| home.join(d)).collect()
    }

    pub fn has(&self, home: &Path, drive: &Path) -> bool {
        self.drive.iter().chain(&self.usb).any(|d| home.join(d) == drive)
    }

    /// Plug a USB drive into the console. False if there are `most` already.
    pub(crate) fn plug(&mut self, home: &Path, drive: &Path, most: usize) -> bool {
        let room = self.usb.len() < most;
        if room && !self.has(home, drive) {
            self.usb.push(within(home, drive));
            // The place decides the port, and each drive should get the same one every time.
            self.usb.sort();
        }
        room || self.has(home, drive)
    }

    pub(crate) fn detach(&mut self, home: &Path, drive: &Path) {
        self.drive.take_if(|d| home.join(d) == drive);
        self.usb.retain(|d| home.join(d) != drive);
    }

    /// List drives. Those `beside` the settings are found by themselves.
    pub(crate) fn link(&mut self, home: &Path, drives: &[PathBuf], beside: &[PathBuf]) {
        self.unlinked.retain(|u| !drives.contains(&home.join(u)));
        self.drives.extend(drives.iter().filter(|d| !beside.contains(d)).map(|d| within(home, d)));
        self.drives.sort();
        self.drives.dedup();
    }

    pub(crate) fn unlink(&mut self, home: &Path, drive: &Path, beside: &[PathBuf]) {
        self.drives.retain(|d| home.join(d) != drive);
        self.detach(home, drive);
        self.unlinked.retain(|u| beside.contains(&home.join(u)) && home.join(u) != drive);
        if beside.iter().any(|b| b == drive) {
            self.unlinked.push(within(home, drive));
        }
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

/// A path as the settings have it: from `home` if it is in there, so that the
/// folder can be moved.
pub(crate) fn within(home: &Path, path: &Path) -> PathBuf {
    path.strip_prefix(home).unwrap_or(path).to_path_buf()
}

/// The file a person starts. An AppImage runs from a folder that is only there
/// while it does; what is inherited from another AppImage does not count.
fn file(program: PathBuf, variable: impl Fn(&str) -> Option<PathBuf>) -> PathBuf {
    // The program's own path has no links in it.
    let folder = variable("APPDIR").and_then(|d| d.canonicalize().ok());
    let inside = folder.is_some_and(|d| program.starts_with(d));
    variable("APPIMAGE").filter(|_| inside).unwrap_or(program)
}

/// The user's folder: `user` next to the program, which makes it portable, or
/// that of the project the program is built from; otherwise the system's place
/// for a program's data.
pub fn home() -> PathBuf {
    let program = std::env::current_exe().ok().map(|p| file(p, |name| std::env::var_os(name).map(PathBuf::from)));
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
    fn changes_at_the_same_time_are_all_kept() {
        let home = std::env::temp_dir().join(format!("xe-view-changes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::thread::scope(|s| {
            for t in 0..4 {
                let home = &home;
                s.spawn(move || {
                    (0..10).for_each(|n| drop(Settings::change(home, |s| s.add_folders(vec![format!("{t}-{n}").into()])).unwrap()))
                });
            }
        });
        assert_eq!(Settings::load(&home).0.folders.len(), 40);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn an_appimage_is_the_file_and_not_what_is_in_it() {
        let at = std::env::temp_dir().join(format!("xe-view-appimage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        std::fs::create_dir_all(at.join("mount")).unwrap();
        let find = |program: PathBuf, folder: &str| {
            file(program, |name| match name {
                "APPIMAGE" => Some("xbox-eos.AppImage".into()),
                "APPDIR" => Some(if folder.is_empty() { PathBuf::new() } else { at.join(folder) }),
                _ => None,
            })
        };
        let program = at.canonicalize().unwrap().join("mount/usr/bin/xbox-eos");
        assert_eq!(find(program.clone(), "mount"), Path::new("xbox-eos.AppImage"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(at.join("mount"), at.join("link")).unwrap();
            assert_eq!(find(program.clone(), "link"), Path::new("xbox-eos.AppImage"));
        }
        assert_eq!(find(program.clone(), ""), program);
        assert_eq!(find("/opt/xbox-eos".into(), "mount"), Path::new("/opt/xbox-eos"));
        assert_eq!(file(program.clone(), |_| None), program);
        std::fs::remove_dir_all(&at).unwrap();
    }

    #[test]
    fn settings_survive_and_unreadable_ones_are_kept() {
        let home = std::env::temp_dir().join(format!("xe-view-settings-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let s = Settings {
            accent: Accent([1, 0xA2, 0xFF]),
            view: View::Covers,
            volume: 0.25,
            fast_drives: true,
            mouse: Mouse::Pointer,
            region: Region::Europe,
            folders: vec!["D:/Games".into()],
            drive: Some("drive.img".into()),
            usb: vec!["stick.img".into(), "D:/other.img".into()],
            keys: [("a".into(), vec!["Space".into()])].into(),
            ..Default::default()
        };
        s.save(&home).unwrap();
        assert_eq!(Settings::load(&home), (s, None));
        assert!(std::fs::read_to_string(home.join(FILE)).unwrap().contains("region = \"europe\""));

        std::fs::write(home.join(FILE), "volume = 0.5\nfrom_a_later_version = 1\n").unwrap();
        assert_eq!(Settings::load(&home).0.volume, 0.5);

        for broken in [&b"volume = ["[..], b"volume = 0.5 # \xFF"] {
            std::fs::write(home.join(FILE), broken).unwrap();
            assert!(Settings::load(&home).1.is_some());
            assert_eq!(std::fs::read(home.join("settings-unreadable.toml")).unwrap(), broken);
        }

        std::fs::create_dir(home.join(FILE)).unwrap();
        assert!(Settings::load(&home).1.is_some(), "it is there, but cannot be opened");
        assert!(Settings::change(&home, |_| panic!("would lose what is in it")).is_err());
        std::fs::remove_dir_all(&home).unwrap();
    }
}
