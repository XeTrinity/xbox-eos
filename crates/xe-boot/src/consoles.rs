//! The user's own consoles, one NAND dump each, and which of them is in use. The first
//! is in the user's folder itself, where the command line looks for it too. Each of the
//! others has a folder in `consoles`, named after its dump.

use std::path::{Path, PathBuf};

use xe_crypto::sha1;
use xe_nand::NandImage;

use crate::BootConfig;
use crate::settings::Settings;
use crate::setup::{self, Collection, Verdict};

/// The id of the console in the user's folder itself.
pub const HOME: &str = "home";

const GONE: &str = "This console is not here any more.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Own {
    pub id: String,
    /// What the user calls it.
    pub name: Option<String>,
}

/// What tells one dump from another, with or without spare data.
pub(crate) fn id(dump: &NandImage) -> String {
    sha1(&[&dump.data])[..8].iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn store(home: &Path) -> PathBuf {
    home.join("consoles")
}

fn folder_of(home: &Path, id: &str) -> PathBuf {
    if id == HOME { home.into() } else { store(home).join(id) }
}

/// Settings can be written by hand: no other names, so that none leads elsewhere.
fn is_stored(home: &Path, id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()) && folder_of(home, id).join("nand.bin").exists()
}

/// The console in use among the user's own, also while an update is used instead.
pub fn current<'a>(home: &Path, s: &'a Settings) -> &'a str {
    if is_stored(home, &s.console) { &s.console } else { HOME }
}

pub(crate) fn folder(home: &Path, s: &Settings) -> PathBuf {
    folder_of(home, current(home, s))
}

fn complete(home: &Path, id: &str) -> bool {
    BootConfig::in_folder(&folder_of(home, id)).complete()
}

/// The files of each that can be started.
pub(crate) fn all(home: &Path) -> impl Iterator<Item = BootConfig> {
    let each = list(home, &Settings::default()).into_iter().map(move |o| BootConfig::in_folder(&folder_of(home, &o.id)));
    each.filter(BootConfig::complete)
}

/// Those that are here, in the order they were added. One whose keys are lost is too, so
/// that they can be brought again.
pub fn list(home: &Path, s: &Settings) -> Vec<Own> {
    let stored = std::fs::read_dir(store(home)).into_iter().flatten().flatten();
    let mut stored: Vec<_> = stored
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|id| is_stored(home, id))
        .map(|id| (folder_of(home, &id).join("nand.bin").metadata().and_then(|m| m.modified()).ok(), id))
        .collect();
    stored.sort();
    std::iter::once(HOME.to_string())
        .chain(stored.into_iter().map(|(_, id)| id))
        .filter(|id| id != HOME || complete(home, id))
        .map(|id| Own { name: s.names.get(&id).cloned(), id })
        .collect()
}

fn known(home: &Path, id: &str) -> Result<(), String> {
    let all = list(home, &Settings::default());
    all.iter().any(|o| o.id == id).then_some(()).ok_or_else(|| GONE.into())
}

/// Start from this console from now on.
pub fn choose(home: &Path, id: &str) -> Result<(), String> {
    known(home, id)?;
    Settings::change(home, |s| (s.console, s.update) = (id.into(), None)).map(drop)
}

/// Give a console a name, or with an empty one take it away.
pub fn rename(home: &Path, id: &str, name: &str) -> Result<(), String> {
    known(home, id)?;
    let change = |s: &mut Settings| match name.trim() {
        "" => drop(s.names.remove(id)),
        name => drop(s.names.insert(id.into(), name.into())),
    };
    Settings::change(home, change).map(drop)
}

/// Take a console off the list. Its files stay, under other names.
pub fn remove(home: &Path, id: &str) -> Result<(), String> {
    known(home, id)?;
    let was = current(home, &Settings::load(home).0) == id;
    setup::unlink(&folder_of(home, id))?;
    let left = list(home, &Settings::default()).into_iter().map(|o| o.id);
    let next = left.into_iter().find(|id| complete(home, id)).unwrap_or(HOME.into());
    let change = |s: &mut Settings| {
        s.names.remove(id);
        if was {
            s.console = next;
        }
    };
    Settings::change(home, change).map(drop)
}

/// Whether a dump belongs in the user's folder itself. Once a console has been there it is
/// for no other, as the quick saves of that one do not say whose they are.
fn fits_home(home: &Path, new: &str) -> bool {
    let is_it = |p: &Path| std::fs::read(p).ok().and_then(|d| NandImage::from_bytes(d).ok()).is_some_and(|d| id(&d) == new);
    let first = BootConfig::in_folder(home);
    if is_it(&first.nand) {
        return true;
    }
    if first.complete() || is_stored(home, new) {
        return false;
    }
    let files = std::fs::read_dir(home).into_iter().flatten().flatten().map(|e| e.path());
    let before: Vec<_> = files.filter(|p| setup::set_aside(p) && p.extension().is_some_and(|e| e == "bin")).collect();
    before.is_empty() || before.iter().any(|p| is_it(p))
}

/// Keep a console that is whole beside the others, and have it be the one in use. A dump
/// that is here already is no other console. Returns whether anything is different now.
pub fn keep(home: &Path, c: &Collection, v: &Verdict) -> Result<bool, String> {
    let new = c.id(v).ok_or("something is still missing")?;
    let place = if fits_home(home, &new) { HOME.to_string() } else { new };
    let news = c.store(v, &folder_of(home, &place))?;
    let other = current(home, &Settings::load(home).0) != place;
    if other {
        Settings::change(home, |s| s.console = place)?;
    }
    Ok(news || other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setup::tests::{backup, bring, bring_nand};

    const A: [u8; 16] = [0x11; 16];
    const B: [u8; 16] = [0x22; 16];

    fn home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("xe-boot-consoles-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    /// As the launcher takes in the files of a console.
    fn add(home: &Path, cpu: &[u8; 16], made: u8) -> bool {
        let mut c = Collection::of_home(home);
        bring(&mut c, cpu, made);
        keep(home, &c, &c.verdict()).unwrap()
    }

    fn used(home: &Path) -> Vec<u8> {
        std::fs::read(BootConfig::chosen(home, &Settings::load(home).0).nand).unwrap()
    }

    fn ids(home: &Path) -> Vec<String> {
        list(home, &Settings::load(home).0).into_iter().map(|o| o.id).collect()
    }

    #[test]
    fn a_second_console_is_kept_beside_the_first() {
        let home = home("beside");
        assert!(add(&home, &A, 1));
        assert!(add(&home, &B, 2));
        assert_eq!(used(&home), backup(&B, 2), "the one just added is used");
        assert_eq!(std::fs::read(home.join("nand.bin")).unwrap(), backup(&A, 1), "where it was");
        assert!(!home.join("nand-old-1.bin").exists());
        let all = ids(&home);
        assert_eq!((all.len(), all[0].as_str()), (2, HOME));

        choose(&home, HOME).unwrap();
        assert_eq!(used(&home), backup(&A, 1));
        choose(&home, &all[1]).unwrap();
        assert_eq!(used(&home), backup(&B, 2));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn two_dumps_of_one_console_are_two_entries() {
        let home = home("dumps");
        add(&home, &A, 1);
        assert!(add(&home, &A, 2));
        assert_eq!(ids(&home).len(), 2);
        assert_eq!(used(&home), backup(&A, 2));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_dump_that_is_here_already_is_chosen_and_not_added_again() {
        let home = home("again");
        add(&home, &A, 1);
        add(&home, &B, 2);
        assert!(!add(&home, &B, 2), "it is in use");
        assert!(add(&home, &A, 1), "it was not in use");
        assert_eq!(used(&home), backup(&A, 1));
        // The key of one that is here is known.
        let mut c = Collection::of_home(&home);
        bring_nand(&mut c, &B, 2);
        assert!(keep(&home, &c, &c.verdict()).unwrap());
        assert_eq!(used(&home), backup(&B, 2));
        assert_eq!(ids(&home).len(), 2);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_removed_console_gives_way_to_another() {
        let home = home("remove");
        add(&home, &A, 1);
        add(&home, &B, 2);
        let second = ids(&home)[1].clone();
        rename(&home, &second, " Trinity ").unwrap();
        assert_eq!(list(&home, &Settings::load(&home).0)[1].name.as_deref(), Some("Trinity"));

        remove(&home, &second).unwrap();
        assert_eq!(used(&home), backup(&A, 1));
        assert_eq!(ids(&home), [HOME]);
        assert!(Settings::load(&home).0.names.is_empty());
        assert_eq!(std::fs::read(store(&home).join(&second).join("nand-old-1.bin")).unwrap(), backup(&B, 2));
        assert!(choose(&home, &second).is_err() && rename(&home, &second, "x").is_err() && remove(&home, &second).is_err());

        add(&home, &B, 2);
        remove(&home, HOME).unwrap();
        assert_eq!(ids(&home), [second.as_str()]);
        assert_eq!(used(&home), backup(&B, 2), "the one in use stays");
        remove(&home, &second).unwrap();
        assert!(ids(&home).is_empty() && !BootConfig::chosen(&home, &Settings::load(&home).0).complete());
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// Quick saves of the first console do not say whose they are.
    #[test]
    fn the_place_of_the_first_console_is_for_no_other() {
        let home = home("place");
        add(&home, &A, 1);
        remove(&home, HOME).unwrap();
        add(&home, &B, 2);
        assert!(!home.join("nand.bin").exists());
        assert_eq!(used(&home), backup(&B, 2));
        add(&home, &A, 1);
        assert_eq!(std::fs::read(home.join("nand.bin")).unwrap(), backup(&A, 1), "back where it was");
        assert_eq!(ids(&home).len(), 2);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_console_without_its_keys_can_be_mended_or_removed() {
        let home = home("keys");
        add(&home, &A, 1);
        add(&home, &B, 2);
        let second = ids(&home)[1].clone();
        let keys = store(&home).join(&second).join("keys.toml");
        std::fs::write(&keys, "damaged").unwrap();
        assert_eq!(ids(&home), [HOME, second.as_str()], "still there to be seen");
        let mut c = Collection::of_home(&home);
        assert!(!c.verdict().ready());
        bring(&mut c, &B, 2);
        assert!(keep(&home, &c, &c.verdict()).unwrap());
        assert_eq!((ids(&home).len(), used(&home)), (2, backup(&B, 2)));

        std::fs::write(&keys, "damaged").unwrap();
        remove(&home, &second).unwrap();
        assert_eq!((ids(&home).len(), used(&home)), (1, backup(&A, 1)));
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn the_folder_of_all_consoles_is_taken_for_the_first() {
        // Large enough to be a backup to one who looks through a folder.
        let large = |cpu, made| [backup(cpu, made), vec![0; 0x100_0000 - 0x4_0000]].concat();
        let home = home("whole");
        std::fs::create_dir_all(store(&home).join("0123456789abcdef")).unwrap();
        for (dir, nand, cpu) in [(home.clone(), large(&A, 1), "11"), (store(&home).join("0123456789abcdef"), large(&B, 2), "22")] {
            std::fs::write(dir.join("nand.bin"), nand).unwrap();
            std::fs::write(dir.join("keys.toml"), format!("cpu_key = \"{}\"\nonebl_key = \"{}\"", cpu.repeat(16), "77".repeat(16)))
                .unwrap();
        }
        let mut c = Collection::default();
        c.add(&home);
        c.store(&c.verdict(), &home).unwrap();
        assert!(std::fs::read(home.join("nand.bin")).unwrap() == large(&A, 1), "another took its place");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_console_that_is_not_there_is_not_looked_for() {
        let home = home("gone");
        add(&home, &A, 1);
        add(&home, &B, 2);
        std::fs::remove_file(home.join("nand.bin")).unwrap();
        for console in ["../elsewhere", "0123456789abcdef", ""] {
            let s = Settings { console: console.into(), ..Settings::default() };
            assert_eq!(current(&home, &s), HOME);
            assert!(!BootConfig::chosen(&home, &s).complete(), "another console in its place");
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn another_console_can_be_brought_one_file_at_a_time() {
        use crate::setup::State;
        let home = home("steps");
        add(&home, &A, 1);
        let mut c = Collection::for_another(&home);
        let v = c.verdict();
        assert_eq!((v.nand, v.cpu_key, v.onebl.good()), (State::Missing, State::Missing, true));
        bring_nand(&mut c, &B, 2);
        let v = c.verdict();
        assert!(v.nand.good() && !v.ready());
        assert_eq!(v.cpu_key, State::Missing, "the other console's key is not in question");
        assert!(keep(&home, &c, &v).is_err());
        std::fs::remove_dir_all(&home).unwrap();
    }
}
