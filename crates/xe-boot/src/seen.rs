//! What was found on the user's disc images, kept so that only new and changed ones are
//! read again. Reading them all takes long from a hard disk that was not in use.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use xe_machine::disc;

use crate::games::{self, Entry};
use crate::swap_in;

/// Who read them. Raise the number behind the version when [`Entry::read`] tells
/// something else about the same file.
const READER: &str = concat!(env!("CARGO_PKG_VERSION"), " 1");

/// For so long after a change a file may change again and keep its time: FAT counts in
/// steps of two seconds.
const SETTLED: Duration = Duration::from_secs(5);

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Known {
    /// Of when this is, see [`stamp`].
    stamp: String,
    entry: Entry,
}

#[derive(Default, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    reader: String,
    #[serde(default)]
    discs: Vec<Known>,
}

/// Size and dates of an image and of the files beside it that say more about it. None if there
/// is no telling whether it is going to stay like this.
fn stamp(path: &Path, now: SystemTime) -> Option<String> {
    let since = |t: SystemTime| t.duration_since(UNIX_EPOCH).map_or_else(|e| -(e.duration().as_nanos() as i128), |d| d.as_nanos() as i128);
    let of = |path: &Path| match std::fs::metadata(path) {
        Ok(m) => {
            let changed = m.modified().ok()?;
            let apart = now.duration_since(changed).unwrap_or_else(|e| e.duration());
            // Another file that took the name can have the same size and change, but it was
            // made at another time. Not every drive keeps that.
            let made = m.created().map_or(0, since);
            (apart > SETTLED).then(|| format!("{} {} {made}", m.len(), since(changed)))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Some("-".into()),
        Err(_) => None,
    };
    let files: Option<Vec<String>> = std::iter::once(path.into()).chain(disc::beside(path)).map(|p| of(&p)).collect();
    Some(files?.join(", "))
}

fn file(home: &Path) -> PathBuf {
    home.join("covers/discs.toml")
}

impl Seen {
    /// Nothing if it cannot be read: then all are read again.
    pub fn load(home: &Path) -> Seen {
        let text = std::fs::read_to_string(file(home)).ok();
        text.and_then(|t| toml::from_str(&t).ok()).filter(|s: &Seen| s.reader == READER).unwrap_or_default()
    }

    /// What is on the images `paths`, which are all there are in `folders` now.
    pub fn read(&mut self, home: &Path, folders: &[&Path], paths: &[PathBuf]) -> Vec<Entry> {
        let mut now = Seen { reader: READER.into(), discs: Vec::new() };
        let entries = paths.iter().map(|path| {
            let stamp = stamp(path, SystemTime::now());
            if let Some(known) = self.discs.iter().find(|k| k.entry.path == *path && Some(&k.stamp) == stamp.as_ref()) {
                now.discs.push(known.clone());
                return known.entry.clone();
            }
            let entry = Entry::read(path).unwrap_or_else(|e| games::unreadable(path, &e));
            if let Some(stamp) = stamp.filter(|_| entry.certain && path.to_str().is_some()) {
                now.discs.push(Known { stamp, entry: entry.clone() });
            }
            entry
        });
        let entries = entries.collect();
        // A drive that is not connected comes back with the same games. Where it belongs there can
        // still be a folder, with nothing in it.
        let away: Vec<_> = folders.iter().filter(|f| !paths.iter().any(|p| p.starts_with(f))).collect();
        let gone = |k: &&Known| !paths.contains(&k.entry.path) && away.iter().any(|f| k.entry.path.starts_with(f));
        now.discs.extend(self.discs.iter().filter(gone).cloned());
        if *self != now {
            *self = now;
            self.save(home);
        }
        entries
    }

    /// If that fails, they are read again next time.
    fn save(&self, home: &Path) {
        if let Ok(text) = toml::to_string(self)
            && std::fs::create_dir_all(home.join("covers")).is_ok()
        {
            let _ = swap_in(&file(home), text.as_bytes());
        }
    }
}

/// Pictures as text, for [`toml`].
pub mod picture {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(picture: &Option<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&picture.as_deref().map(xe_crypto::hex).unwrap_or_default())
    }

    pub fn deserialize<'a, D: Deserializer<'a>>(d: D) -> Result<Option<Vec<u8>>, D::Error> {
        let bytes = xe_crypto::parse_hex(&String::deserialize(d)?).map_err(D::Error::custom)?;
        Ok(Some(bytes).filter(|b| !b.is_empty()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_beside_an_image_counts_as_a_change_of_it() {
        let dir = std::env::temp_dir().join(format!("xe-boot-beside-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("game.iso");
        let write = |path: &Path| {
            std::fs::write(path, "x").unwrap();
            let f = std::fs::File::options().write(true).open(path).unwrap();
            f.set_modified(SystemTime::now() - 2 * SETTLED).unwrap();
        };
        let stamp = || stamp(&image, SystemTime::now()).unwrap();
        write(&image);
        let mut stamps = vec![stamp()];
        for ending in ["ss", "security", "pfi"] {
            write(&image.with_extension(ending));
            stamps.push(stamp());
        }
        write(&image.with_extension("txt"));
        assert_eq!(stamps.last(), Some(&stamp()));
        stamps.dedup();
        assert_eq!(stamps.len(), 4);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_that_changed_just_now_may_change_again() {
        let image = std::env::temp_dir().join(format!("xe-boot-just-now-{}.iso", std::process::id()));
        std::fs::write(&image, "x").unwrap();
        let changed = std::fs::metadata(&image).unwrap().modified().unwrap();
        let (moment, year) = (Duration::from_secs(1), Duration::from_secs(31_536_000));
        let known = |now| stamp(&image, now).is_some();
        assert_eq!([changed, changed + moment, changed - moment].map(known), [false; 3]);
        assert_eq!([changed + year, changed - year].map(known), [true; 2], "a clock can be wrong");
        std::fs::remove_file(&image).unwrap();
    }
}
