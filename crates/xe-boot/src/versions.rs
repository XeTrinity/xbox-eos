//! What goes wrong with a user's drives when they change to another dashboard. A real
//! console never goes back to an older one, so Microsoft made nothing for that.
//!
//! [`GROUPS`] and [`ISSUES`] are all that is known. The warnings come from them, and
//! docs/GUIDE.md shows them as a table.

use std::collections::{BTreeMap, BTreeSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::BootConfig;
use crate::about::About;
use crate::drives::too_large;
use crate::settings::{Settings, within};

/// Dashboards that were tried and between which a user can change freely. The groups go
/// from old to new.
#[derive(Debug, Serialize)]
pub struct Group {
    /// Those tried with Microsoft's update. To add one, put it into this list.
    pub update: &'static [u16],
    /// Those tried with an image made from a console's own backup.
    pub backup: &'static [u16],
}

/// The change that brings an issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum When {
    /// To the first dashboard or an older one, from the second or a newer one.
    Older([u16; 2]),
    /// To the second dashboard or a newer one, from the first or an older one.
    Newer([u16; 2]),
    /// From the user's own backup to Microsoft's update or back, whatever the dashboards.
    OtherConsole,
    /// From Microsoft's update to the user's own backup, whatever the dashboards.
    ToBackup,
}

/// What an issue is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Touches {
    Profiles,
    Saves,
    Games,
    UsbDrives,
    Settings,
}

/// How an issue is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Known {
    /// Seen on a console that starts from Microsoft's update.
    Update,
    /// Seen with an image made from a console's own backup.
    Backup,
    /// Read there.
    Read(&'static str),
}

#[derive(Debug, Serialize)]
pub struct Issue {
    pub when: When,
    pub touches: &'static [Touches],
    /// What goes wrong, for a player.
    pub what: &'static str,
    pub advice: &'static str,
    /// Whether all is as before once the user goes back.
    pub undone: bool,
    pub known: &'static [Known],
}

pub static GROUPS: &[Group] = &[
    Group { update: &[16091], backup: &[9199, 12416, 12625, 13599, 13604, 14719, 15574] },
    Group {
        update: &[
            16113, 16133, 16145, 16154, 16167, 16178, 16189, 16191, 16197, 16202, 16203, 16517, 16525, 16529, 16531, 16535, 16536, 16537,
            16547, 16747, 16756, 16767, 17148, 17150, 17309, 17335, 17345, 17349, 17419, 17423, 17489, 17502, 17511, 17526, 17544, 17559,
        ],
        backup: &[16202, 17511, 17559],
    },
];

pub static ISSUES: &[Issue] = &[
    Issue {
        when: When::OtherConsole,
        touches: &[Touches::Profiles, Touches::Saves],
        what: "Your own console and Microsoft's update cannot use each other's profiles, and call them corrupted.",
        advice: "Do not delete them: with their saves they work again where they were made.",
        undone: true,
        known: &[Known::Update, Known::Backup],
    },
    Issue {
        when: When::ToBackup,
        touches: &[Touches::Games],
        what: "Your own console calls games corrupted that were installed with Microsoft's update.",
        advice: "Do not delete them: they are fine again with the update, and their discs still start.",
        undone: true,
        known: &[Known::Update, Known::Backup],
    },
    Issue {
        when: When::Older([16091, 16113]),
        touches: &[Touches::UsbDrives],
        what: "Dashboards up to 16091 cannot read a USB drive of more than 16 GB.",
        advice: "Do not set it up there, or you lose what is on it. Newer dashboards still read it.",
        undone: true,
        // The blog has it that 16197 was the first to use more. The beta 16113 already does.
        known: &[Known::Update, Known::Backup, Known::Read("fatxplorer.eaton-works.com, 22 October 2012")],
    },
];

/// The console that used a drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Used {
    /// None if the user's backup does not tell which one starts.
    pub dashboard: Option<u16>,
    /// Whether it started from the user's own backup, not from Microsoft's update.
    pub backup: bool,
}

impl Used {
    fn tried(self) -> bool {
        self.dashboard.is_some_and(|d| GROUPS.iter().any(|g| if self.backup { g.backup } else { g.update }.contains(&d)))
    }

    /// Its dashboard, and whose it is if the other console is of the other kind.
    fn name(self, other: Used) -> String {
        let number = self.dashboard.map_or("an unknown one".into(), |d| d.to_string());
        match self.backup {
            backup if backup == other.backup => number,
            true => format!("{number} of your own console"),
            false => format!("{number} of Microsoft's update"),
        }
    }
}

/// What a change from one console to another brings. It is only safe if both lists are empty.
#[derive(Debug, Default, Serialize)]
pub struct Change {
    /// Dashboards that nobody tried: there may be more issues than those listed.
    pub not_tried: Vec<Option<u16>>,
    pub issues: Vec<&'static Issue>,
}

/// Two unknown dashboards count as the same, or each start would bring a warning.
pub fn change(from: Used, to: Used) -> Change {
    if from == to {
        return Change::default();
    }
    let both = from.dashboard.zip(to.dashboard);
    let brings = |i: &&Issue| match i.when {
        When::Older([old, new]) => both.is_some_and(|(from, to)| from >= new && to <= old),
        When::Newer([old, new]) => both.is_some_and(|(from, to)| from <= old && to >= new),
        When::OtherConsole => from.backup != to.backup,
        When::ToBackup => !from.backup && to.backup,
    };
    let mut not_tried: Vec<_> = [from, to].into_iter().filter(|u| !u.tried()).map(|u| u.dashboard).collect();
    not_tried.dedup();
    Change { not_tried, issues: ISSUES.iter().filter(brings).collect() }
}

/// In the user's folder: which console used each drive last.
const FILE: &str = "last-dashboards.toml";

type Drives = BTreeMap<PathBuf, Used>;

/// Empty if there is none, or a damaged one. An error if it cannot be read now.
fn read(home: &Path) -> Result<Drives, String> {
    let path = home.join(FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(toml::from_str(&text).unwrap_or_default()),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) => Ok(Drives::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// The name of a drive in that file, the same however the user gave its path.
fn key(home: &Path, drive: &Path) -> PathBuf {
    let whole = |p: &Path| p.canonicalize().or_else(|_| std::path::absolute(p)).unwrap_or_else(|_| p.into());
    within(&whole(home), &whole(drive))
}

/// What a start of the console in `s` would tell the user about their drives. With another
/// update in `s` it tells what choosing that one brings, even before it is downloaded.
pub fn warnings(home: &Path, s: &Settings) -> Vec<String> {
    let cfg = BootConfig { hdd: s.attached(home), usb: s.usb(home), ..BootConfig::chosen(home, s) };
    let own = || About::of_files(&cfg).map(|a| Used { dashboard: a.dashboard, backup: true });
    let used = s.update.map(|dashboard| Used { dashboard: Some(dashboard), backup: false }).or_else(own);
    used.map_or_else(Vec::new, |to| before_start(home, &cfg, to))
}

/// What to tell the user before the console `cfg`, which is `to`, starts with its drives.
pub(crate) fn before_start(home: &Path, cfg: &BootConfig, to: Used) -> Vec<String> {
    let last = read(home).unwrap_or_default();
    let drives = cfg.hdd.iter().map(|d| (d, false)).chain(cfg.usb.iter().map(|d| (d, true)));
    let mut told = Vec::new();
    for (drive, usb) in drives {
        let Some(&from) = last.get(&key(home, drive)) else { continue };
        let c = change(from, to);
        // The only issue of USB drives alone is that some are too large.
        let of_it = c.issues.iter().filter(|i| i.touches != [Touches::UsbDrives] || usb && too_large(drive));
        told.extend(of_it.map(|i| format!("{} {}", i.what, i.advice)));
        if !c.not_tried.is_empty() {
            told.push(format!(
                "Your drives go from dashboard {} to {}, and nobody has tried what that does to them. To be safe, turn the console off, copy the files of your drives, and start it again.",
                from.name(to),
                to.name(from)
            ));
        }
    }
    let mut seen = BTreeSet::new();
    told.retain(|t| seen.insert(t.clone()));
    told
}

/// Remember that the console `cfg` starts as `used`.
pub(crate) fn remember(home: &Path, cfg: &BootConfig, used: Used) -> Result<(), String> {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(|e| e.into_inner());
    let before = read(home)?;
    let mut drives = before.clone();
    drives.extend(cfg.hdd.iter().chain(&cfg.usb).map(|d| (key(home, d), used)));
    if drives == before {
        return Ok(());
    }
    let (path, part) = (home.join(FILE), home.join("last-dashboards.toml.part"));
    let text = toml::to_string_pretty(&drives).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(home)
        .and_then(|()| std::fs::write(&part, text))
        .and_then(|()| std::fs::rename(&part, &path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drives::{self, tests::lay_out};

    const fn update(dashboard: u16) -> Used {
        Used { dashboard: Some(dashboard), backup: false }
    }

    const fn backup(dashboard: u16) -> Used {
        Used { dashboard: Some(dashboard), backup: true }
    }

    const UNKNOWN: Used = Used { dashboard: None, backup: true };

    fn touched(from: Used, to: Used) -> Vec<Touches> {
        change(from, to).issues.iter().flat_map(|i| i.touches).copied().collect()
    }

    #[test]
    fn inside_a_group_nothing_goes_wrong() {
        for g in GROUPS {
            for (list, used) in [(g.update, update as fn(u16) -> Used), (g.backup, backup)] {
                for (&from, &to) in list.iter().flat_map(|a| list.iter().map(move |b| (a, b))) {
                    let c = change(used(from), used(to));
                    assert!(c.not_tried.is_empty() && c.issues.is_empty(), "{from} to {to}: {c:?}");
                }
            }
        }
    }

    #[test]
    fn a_dashboard_nobody_tried_is_never_called_safe() {
        assert_eq!(change(update(17559), update(17000)).not_tried, [Some(17000)]);
        assert_eq!(change(update(1), update(2)).not_tried, [Some(1), Some(2)]);
        assert_eq!(change(backup(17000), backup(17559)).not_tried, [Some(17000)]);
        assert_eq!(change(backup(17559), UNKNOWN).not_tried, [None]);
        assert!(change(update(17000), update(17000)).not_tried.is_empty(), "nothing changes");
        // Known issues are told all the same.
        assert_eq!(touched(backup(17559), backup(9000)), [Touches::UsbDrives]);
    }

    #[test]
    fn an_issue_holds_in_its_direction() {
        assert_eq!(touched(backup(17559), backup(15574)), [Touches::UsbDrives]);
        assert_eq!(touched(backup(15574), backup(17559)), []);
        assert_eq!(touched(update(17559), update(16091)), [Touches::UsbDrives]);
        assert_eq!(touched(update(17559), update(16113)), []);
        for (from, to) in [(update(17559), backup(17559)), (backup(17559), update(17559))] {
            assert!(touched(from, to).contains(&Touches::Profiles));
        }
        assert!(touched(update(17559), backup(17559)).contains(&Touches::Games));
        assert!(!touched(backup(17559), update(17559)).contains(&Touches::Games));
        assert_eq!(touched(update(17559), UNKNOWN), touched(update(17559), backup(17559)));
    }

    #[test]
    fn a_drive_brings_the_warnings_of_the_dashboard_it_was_used_with() {
        let home = std::env::temp_dir().join(format!("xe-boot-versions-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        for name in ["a.img", "b.img"] {
            std::fs::write(home.join(name), []).unwrap();
        }
        let cfg = |hdd: &str| BootConfig { hdd: Some(home.join(hdd)), ..Default::default() };
        assert!(before_start(&home, &cfg("a.img"), backup(17559)).is_empty(), "a drive that is new to us");
        remember(&home, &cfg("a.img"), backup(17559)).unwrap();
        remember(&home, &cfg("b.img"), update(17559)).unwrap();
        assert!(before_start(&home, &cfg("a.img"), backup(17559)).is_empty());
        assert!(before_start(&home, &cfg("b.img"), update(17559)).is_empty());

        assert_eq!(before_start(&home, &cfg("a.img"), update(17559)).len(), 1);
        assert_eq!(before_start(&home, &cfg("a.img"), backup(15574)).len(), 0, "no USB drive is there");
        let told = before_start(&home, &cfg("a.img"), backup(17000));
        assert!(told.len() == 1 && told[0].contains("from dashboard 17559 to 17000,"), "{told:?}");
        remember(&home, &cfg("b.img"), update(17489)).unwrap();
        let told = before_start(&home, &cfg("b.img"), backup(17489)).join(" ");
        assert!(told.contains("17489 of Microsoft's update to 17489 of your own console"), "{told}");

        let chosen = |update| Settings { update: Some(update), drive: Some("a.img".into()), ..Default::default() };
        assert_eq!(warnings(&home, &chosen(17559)).len(), 1, "before it is downloaded");

        remember(&home, &cfg("a.img"), update(17559)).unwrap();
        assert!(warnings(&home, &chosen(17559)).is_empty());
        assert!(before_start(&home, &cfg("a.img"), update(17559)).is_empty(), "told once");

        remember(&home, &cfg("a.img"), UNKNOWN).unwrap();
        assert!(before_start(&home, &cfg("a.img"), UNKNOWN).is_empty());
        assert_eq!(before_start(&home, &cfg("a.img"), update(17559)).len(), 2);

        let moved = home.with_extension("moved");
        let _ = std::fs::remove_dir_all(&moved);
        std::fs::rename(&home, &moved).unwrap();
        let there = BootConfig { hdd: Some(moved.join("b.img")), ..Default::default() };
        assert!(!before_start(&moved, &there, backup(17559)).is_empty(), "the user's folder can be moved");
        std::fs::remove_dir_all(&moved).unwrap();
    }

    #[test]
    fn a_large_usb_drive_is_warned_about_before_a_dashboard_that_cannot_read_it() {
        let home = std::env::temp_dir().join(format!("xe-boot-versions-usb-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let [small, large, blank] = ["small", "large", "blank"].map(|n| drives::make(&home, n, 32, true).unwrap());
        lay_out(&small, 15);
        lay_out(&large, 17);
        let cfg = |usb: &PathBuf| BootConfig { usb: vec![usb.clone()], ..Default::default() };
        for usb in [&small, &large, &blank] {
            remember(&home, &cfg(usb), backup(17559)).unwrap();
        }
        assert!(before_start(&home, &cfg(&small), backup(15574)).is_empty());
        assert_eq!(before_start(&home, &cfg(&large), backup(15574)).len(), 1);
        assert!(before_start(&home, &cfg(&large), backup(16202)).is_empty());
        assert!(before_start(&home, &cfg(&blank), backup(15574)).is_empty(), "nothing is on it");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_drive_is_the_same_however_its_path_is_written() {
        let home = std::env::temp_dir().join(format!("xe-boot-versions-paths-{}", std::process::id()));
        std::fs::create_dir_all(home.join("drives")).unwrap();
        std::fs::write(home.join("drives/a.img"), []).unwrap();
        let cfg = |hdd: PathBuf| BootConfig { hdd: Some(hdd), ..Default::default() };
        remember(&home, &cfg(home.join("drives/a.img")), update(17559)).unwrap();
        let mut others = vec![home.join("drives/../drives/a.img")];
        if home.join("DRIVES/A.IMG").exists() {
            others.push(home.join("DRIVES/A.IMG"));
        }
        for other in others {
            assert!(!before_start(&home, &cfg(other.clone()), backup(17559)).is_empty(), "{}", other.display());
        }
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn what_is_known_of_other_drives_is_not_lost() {
        let home = std::env::temp_dir().join(format!("xe-boot-versions-lost-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        // A folder in its place cannot be read, as a file that is locked.
        std::fs::create_dir_all(home.join(FILE)).unwrap();
        let cfg = BootConfig { hdd: Some(home.join("a.img")), ..Default::default() };
        assert!(remember(&home, &cfg, update(17559)).is_err());
        assert_eq!(std::fs::read_dir(&home).unwrap().count(), 1, "nothing is made to take its place");

        std::fs::remove_dir(home.join(FILE)).unwrap();
        std::fs::write(home.join(FILE), "damaged = [").unwrap();
        remember(&home, &cfg, update(17559)).unwrap();
        assert_eq!(read(&home).unwrap().len(), 1, "a new start");
        std::fs::remove_dir_all(&home).unwrap();
    }
}
