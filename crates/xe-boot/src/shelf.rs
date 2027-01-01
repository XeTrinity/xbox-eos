//! The user's games: the disc images in their folders, with the names and
//! pictures that their programs have, kept for the next time.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::games::{self, Entry};
use crate::swap_in;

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

/// The best picture there is of a game, a PNG. The one a disc has for the dashboard to
/// show can be of another game: that of Modern Warfare 2 is of Call of Duty 4.
pub fn picture(home: &Path, e: &Entry) -> Option<Vec<u8>> {
    let own = || std::fs::read(own_file(home, &key(e))).ok().filter(|p| !p.is_empty());
    std::fs::read(cover_file(home, e)).ok().or_else(own).or_else(|| e.picture.clone())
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

fn names(home: &Path) -> BTreeMap<String, String> {
    let names = std::fs::read_to_string(home.join("covers/names.toml"));
    names.ok().and_then(|t| toml::from_str(&t).ok()).unwrap_or_default()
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
        Shelf { entries: Vec::new(), names: names(home) }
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

    /// Look into the programs of games that nobody has looked into yet, for about as long
    /// as `time` and while `may`. Returns whether anything is known now that was not.
    pub fn look_inside(&mut self, home: &Path, time: Duration, may: impl Fn() -> bool) -> Result<bool, String> {
        let (began, mut news) = (Instant::now(), false);
        let games: Vec<_> = self.entries.iter().filter(|e| e.playable()).filter_map(|e| Some((e.title_id?, e.path.clone()))).collect();
        for (id, path) in games {
            if news && began.elapsed() > time || !may() {
                break;
            }
            let key = format!("{id:08X}");
            let file = own_file(home, &key);
            // With a picture and no name, two programs have learned at the same moment.
            if std::fs::metadata(&file).is_ok_and(|m| m.len() == 0 || self.names.contains_key(&key)) {
                continue;
            }
            match games::look_inside(&path) {
                Ok(Some((name, picture))) if !picture.is_empty() => self.learn(home, id, name, &picture)?,
                Ok(found) => {
                    if let Some((name, _)) = found {
                        self.learn(home, id, name, &[])?;
                    }
                    // An empty one says that there is none.
                    std::fs::create_dir_all(home.join("covers"))
                        .and_then(|()| std::fs::write(&file, []))
                        .map_err(|e| format!("{}: {e}", file.display()))?;
                }
                // Its drive may be gone, or it is still being copied. Next time, then.
                Err(_) => continue,
            }
            news = true;
        }
        Ok(news)
    }

    /// Keep what a game has said about itself. `picture` is empty if it has none.
    pub fn learn(&mut self, home: &Path, id: u32, name: String, picture: &[u8]) -> Result<(), String> {
        let id = format!("{id:08X}");
        let folder = home.join("covers");
        // The launcher and the console's window both do this.
        self.names.extend(names(home));
        self.names.insert(id.clone(), name);
        self.name();
        let names = toml::to_string(&self.names).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(&folder).map_err(|e| format!("{}: {e}", folder.display()))?;
        swap_in(&folder.join("names.toml"), names.as_bytes())?;
        if picture.is_empty() { Ok(()) } else { swap_in(&own_file(home, &id), picture) }
    }
}

pub fn open(path: &Path) {
    let program = if cfg!(windows) { "explorer" } else { "xdg-open" };
    let _ = std::process::Command::new(program).arg(path).spawn();
}

/// Open the folder a file is in, with the file marked where that is possible.
pub fn reveal(path: &Path) {
    #[cfg(windows)]
    let _ = {
        use std::os::windows::process::CommandExt;
        std::process::Command::new("explorer").raw_arg(format!("/select,\"{}\"", path.display())).spawn()
    };
    #[cfg(not(windows))]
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
    fn the_picture_in_a_games_program_goes_before_the_one_for_the_dashboard() {
        let home = std::env::temp_dir().join(format!("xe-boot-wrong-picture-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let mut e = games::unreadable(Path::new("Some Game.iso"), &std::io::ErrorKind::NotFound.into());
        (e.title_id, e.picture) = (Some(0x1234), Some(b"another game's".to_vec()));
        Shelf::empty(&home).learn(&home, 0x1234, "Some Game".into(), b"its own").unwrap();
        assert_eq!(picture(&home, &e).unwrap(), b"its own");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn names_that_two_programs_learn_at_once_are_all_kept() {
        let home = std::env::temp_dir().join(format!("xe-boot-two-shelves-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let (mut launcher, mut window) = (Shelf::empty(&home), Shelf::empty(&home));
        launcher.learn(&home, 1, "One".into(), &[]).unwrap();
        window.learn(&home, 2, "Two".into(), &[]).unwrap();
        assert_eq!(names(&home).into_values().collect::<Vec<_>>(), ["One", "Two"]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_game_without_a_picture_is_looked_into_once() {
        let home = std::env::temp_dir().join(format!("xe-boot-look-once-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let game = |name: &str, id| {
            let mut e = games::unreadable(&home.join(name), &std::io::ErrorKind::NotFound.into());
            (e.kind, e.title_id) = (games::Kind::Game, Some(id));
            e
        };
        std::fs::write(home.join("no game.iso"), [0; 64]).unwrap();
        let mut shelf = Shelf { entries: vec![game("gone.iso", 1), game("no game.iso", 2)], ..Shelf::default() };
        let mut look = |may| shelf.look_inside(&home, Duration::ZERO, || may).unwrap();
        assert!(!look(false));
        assert!(look(true));
        assert!(!look(true), "the one that is gone is no news");
        assert!(own_file(&home, "00000002").exists() && !own_file(&home, "00000001").exists());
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
