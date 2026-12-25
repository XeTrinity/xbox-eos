//! The user's games: the disc images in their folders, with the names and
//! pictures that were learned while they ran.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::games::{self, Entry};

const FOLDERS_DEEP: usize = 4;

#[derive(Default)]
pub struct Shelf {
    pub entries: Vec<Entry>,
    /// Names of games by their number.
    names: BTreeMap<String, String>,
}

fn key(e: &Entry) -> String {
    e.title_id.map_or_else(|| e.title.replace(|c: char| !c.is_alphanumeric(), "-"), |id| format!("{id:08X}"))
}

/// Where the picture a player took of a game is kept.
pub fn cover_file(home: &Path, e: &Entry) -> PathBuf {
    home.join("covers").join(key(e) + ".png")
}

/// Where the picture a game has for itself is kept.
fn own_file(home: &Path, key: &str) -> PathBuf {
    home.join("covers").join(format!("{key}-own.png"))
}

/// The best picture there is of a game, a PNG.
pub fn picture(home: &Path, e: &Entry) -> Option<Vec<u8>> {
    let own = || e.picture.clone().or_else(|| std::fs::read(own_file(home, &key(e))).ok().filter(|p| !p.is_empty()));
    std::fs::read(cover_file(home, e)).ok().or_else(own)
}

/// Give a game another picture, a PNG, or its own again.
pub fn set_cover(home: &Path, e: &Entry, png: Option<&[u8]>) -> Result<(), String> {
    let file = cover_file(home, e);
    let done = match png {
        Some(png) => std::fs::create_dir_all(home.join("covers")).and_then(|()| std::fs::write(&file, png)),
        None => std::fs::remove_file(&file),
    };
    done.map_err(|e| format!("{}: {e}", file.display()))
}

fn read(home: &Path, folders: &[PathBuf], path: &Path) -> Entry {
    let mut e = Entry::read(path).unwrap_or_else(|e| games::unreadable(path, &e));
    // What the folder with all games is called says nothing about one.
    if path.parent().is_some_and(|d| d != home && folders.iter().all(|f| f != d)) {
        e.name_by_folder();
    }
    e
}

impl Shelf {
    /// A shelf without games, which knows the names learned so far.
    pub fn empty(home: &Path) -> Shelf {
        let names = std::fs::read_to_string(home.join("covers/names.toml"));
        Shelf { entries: Vec::new(), names: names.ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default() }
    }

    /// Everything in the user's own folder and in `folders`.
    pub fn look(home: &Path, folders: &[PathBuf]) -> Shelf {
        let all = std::iter::once(home).chain(folders.iter().map(PathBuf::as_path));
        let mut paths: Vec<PathBuf> = all.flat_map(|f| games::images(f, FOLDERS_DEEP)).collect();
        paths.sort();
        paths.dedup();
        let entries = paths.iter().map(|p| read(home, folders, p)).collect();
        let mut shelf = Shelf { entries, ..Shelf::empty(home) };
        shelf.name();
        shelf.entries.sort_by_key(|e| (!e.playable(), e.title.to_lowercase()));
        shelf
    }

    /// Take in a game from wherever it is, if it is new here.
    pub fn add(&mut self, home: &Path, folders: &[PathBuf], path: &Path) {
        if self.entry(path).is_none() {
            self.entries.push(read(home, folders, path));
            self.name();
        }
    }

    pub fn entry(&self, path: &Path) -> Option<&Entry> {
        self.entries.iter().find(|e| e.path == path)
    }

    fn name(&mut self) {
        for e in self.entries.iter_mut().filter(|e| e.guessed) {
            if let Some(n) = self.names.get(&key(e)) {
                e.title = n.clone();
            }
        }
    }

    /// The number of a game that only its file has given a name so far.
    pub fn nameless(&self, path: &Path) -> Option<u32> {
        self.entry(path).filter(|e| e.guessed && !self.names.contains_key(&key(e)))?.title_id
    }

    /// Keep what a running game has said about itself. `picture` is empty if it
    /// has none.
    pub fn learn(&mut self, home: &Path, id: u32, name: String, picture: &[u8]) -> Result<(), String> {
        let id = format!("{id:08X}");
        let folder = home.join("covers");
        self.names.insert(id.clone(), name);
        self.name();
        let names = toml::to_string(&self.names).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&folder)
            .and_then(|()| std::fs::write(folder.join("names.toml"), names))
            .and_then(|()| if picture.is_empty() { Ok(()) } else { std::fs::write(own_file(home, &id), picture) })
            .map_err(|e| format!("{}: {e}", folder.display()))
    }
}

pub fn open(path: &Path) {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let _ = std::process::Command::new(program).arg(path).spawn();
}

/// Open the folder a file is in, with the file marked where that is possible.
pub fn reveal(path: &Path) {
    #[cfg(windows)]
    let _ = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn()
    };
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg("-R").arg(path).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(path.parent().unwrap_or(path)).spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chosen_cover_goes_before_the_games_own_picture_until_it_is_taken_away() {
        let home = std::env::temp_dir().join(format!("xe-boot-covers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let mut e = games::unreadable(Path::new("Some Game.iso"), &std::io::ErrorKind::NotFound.into());
        e.picture = Some(b"own".to_vec());
        assert_eq!(picture(&home, &e).unwrap(), b"own");
        set_cover(&home, &e, Some(b"chosen")).unwrap();
        assert_eq!(picture(&home, &e).unwrap(), b"chosen");
        set_cover(&home, &e, None).unwrap();
        assert_eq!(picture(&home, &e).unwrap(), b"own");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_game_with_a_name_and_no_picture_has_none() {
        let home = std::env::temp_dir().join(format!("xe-boot-no-picture-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let mut e = games::unreadable(Path::new("Some Game.iso"), &std::io::ErrorKind::NotFound.into());
        e.title_id = Some(0x1234);
        Shelf::empty(&home).learn(&home, 0x1234, "Harbour Lights".into(), &[]).unwrap();
        assert_eq!(picture(&home, &e), None);
        assert_eq!(Shelf::empty(&home).names["00001234"], "Harbour Lights");
        std::fs::remove_dir_all(&home).unwrap();
    }
}
