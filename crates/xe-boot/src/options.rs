//! What a user can set in the dashboard, read and changed while the console is off.
//! There is no second copy: these are the console's own settings, in the file that
//! keeps them for its next start.
//!
//! Which setting has which number and value was observed: each was changed in
//! dashboard 17559 and compared, with a system update and on a Trinity with its own
//! NAND. The Xenia project (`xconfig.h`) has the same numbers.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use xe_kernel::settings::{self, Settings, USER};
use xe_nand::NandImage;

use crate::region::Region;
use crate::{BootConfig, flash, swap_in, zone};

/// Where a setting is.
#[derive(Clone, Copy)]
struct Place {
    /// Among those of a user, for our own kernel.
    number: u16,
    /// In the console's own record, in its flash.
    at: usize,
    bytes: usize,
}

const fn place(number: u16, at: usize, bytes: usize) -> Place {
    Place { number, at, bytes }
}

/// See [`zone::Zone::settings`].
#[rustfmt::skip]
const ZONE: [Place; 7] = [
    place(1, 0x08, 4), place(2, 0x0C, 4), place(3, 0x10, 4), place(4, 0x14, 4), place(5, 0x18, 4), place(6, 0x1C, 4), place(7, 0x20, 4),
];
const LANGUAGE: Place = place(9, 0x2C, 4);
const VIDEO: Place = place(0xA, 0x30, 4);
const FLAGS: Place = place(0xC, 0x38, 4);
const COUNTRY: Place = place(0xE, 0x40, 1);
/// The size over HDMI for our own kernel and over VGA for the console's: each has
/// that screen only.
const SCREEN: Place = place(0x13, flash::VGA_SIZE, 4);

/// In [`VIDEO`], for a size that is not wide by itself.
const WIDE: u32 = 0x1_0000;

/// In [`FLAGS`].
mod flag {
    pub const NO_DAYLIGHT_SAVING: u32 = 0x2;
    pub const DAY_OF_24_HOURS: u32 = 0x8;
    /// The first setup is done.
    pub const SET_UP: u32 = 0x40;
    pub const NO_SOUNDS: u32 = 0x100;
    /// Of the first setup only the last page is left.
    pub const ANSWERED: u32 = 0x8000;
    pub const START_DISC: u32 = 0x2000;
    pub const START_MEDIA_CENTER: u32 = 0x2_0000;
}

/// For a console that starts the disc this once, whatever its user has chosen. That is
/// not to be lost when the console saves its settings.
pub(crate) struct StartDisc {
    pub chosen: u32,
}

impl StartDisc {
    const BITS: u32 = flag::START_DISC | flag::START_MEDIA_CENTER;

    fn flags(flags: u32) -> (u32, StartDisc) {
        (flags & !Self::BITS | flag::START_DISC, StartDisc { chosen: flags & Self::BITS })
    }

    /// The flags to save. What the user has chosen since then stays.
    fn kept(&self, flags: u32) -> u32 {
        if flags & Self::BITS == flag::START_DISC { flags & !Self::BITS | self.chosen } else { flags }
    }

    pub fn in_update(settings: &mut Settings) -> Option<StartDisc> {
        let (new, start) = Self::flags(settings.get(&(USER, FLAGS.number)).map_or(Some(0), |v| be(v))?);
        settings.insert((USER, FLAGS.number), new.to_be_bytes().into());
        Some(start)
    }

    /// The settings to save, of those that the console wants to.
    pub fn of_update(&self, file: Vec<u8>) -> Vec<u8> {
        let (mut settings, _) = settings::read(&file);
        let Some(flags) = settings.get(&(USER, FLAGS.number)).and_then(|v| be(v)) else { return file };
        settings.insert((USER, FLAGS.number), self.kept(flags).to_be_bytes().into());
        settings::write(&settings)
    }

    pub fn in_flash(flash: &mut NandImage) -> Option<StartDisc> {
        let (new, start) = Self::flags(flash::setting(flash, FLAGS.at)?);
        flash::set(flash, FLAGS.at, new);
        Some(start)
    }

    pub fn of_flash(&self, flash: &mut NandImage) {
        if let Some(flags) = flash::setting(flash, FLAGS.at) {
            flash::set(flash, FLAGS.at, self.kept(flags));
        }
    }
}

fn be(value: &[u8]) -> Option<u32> {
    Some(u32::from_be_bytes(value.try_into().ok()?))
}

const LANGUAGES: [(u8, &str); 16] = [
    (1, "English"),
    (3, "Deutsch"),
    (5, "Español"),
    (4, "Français"),
    (6, "Italiano"),
    (16, "Nederlands"),
    (15, "Norsk (Bokmål)"),
    (11, "Polski"),
    (9, "Português"),
    (12, "Русский"),
    (13, "Svenska"),
    (14, "Türkçe"),
    (2, "日本語"),
    (7, "한국어"),
    (8, "中文(繁體)"),
    (17, "中文(简体)"),
];

#[rustfmt::skip]
const COUNTRIES: [(u8, &str); 42] = [
    (4, "Argentina"), (6, "Australia"), (5, "Austria"), (8, "Belgium"), (13, "Brazil"), (16, "Canada"), (19, "Chile"),
    (21, "Colombia"), (23, "Czech Republic"), (25, "Denmark"), (32, "Finland"), (34, "France"), (24, "Germany"), (37, "Greece"),
    (39, "Hong Kong SAR"), (42, "Hungary"), (46, "India"), (44, "Ireland"), (45, "Israel"), (50, "Italy"), (53, "Japan"),
    (56, "Korea"), (71, "Mexico"), (74, "Netherlands"), (76, "New Zealand"), (75, "Norway"), (82, "Poland"), (84, "Portugal"),
    (88, "Russia"), (89, "Saudi Arabia"), (91, "Singapore"), (93, "Slovakia"), (109, "South Africa"), (31, "Spain"), (90, "Sweden"),
    (18, "Switzerland"), (101, "Taiwan"), (99, "Turkey"), (1, "United Arab Emirates"), (35, "United Kingdom"), (103, "United States"),
    (111, "Other"),
];

/// Those that both kernels have, and whether they are wide.
const SIZES: [(u16, u16, bool); 10] = [
    (640, 480, false),
    (848, 480, true),
    (1024, 768, false),
    (1280, 720, true),
    (1280, 768, true),
    (1280, 1024, false),
    (1360, 768, true),
    (1440, 900, true),
    (1680, 1050, true),
    (1920, 1080, true),
];

/// What is set. None is something that was never chosen, or that only the console
/// knows.
#[derive(Debug, PartialEq, Serialize)]
pub struct Options {
    pub language: Option<u8>,
    pub country: Option<u8>,
    /// `1280 x 720`
    pub size: Option<String>,
    /// Whether the screen is. None if the size leaves no choice.
    pub wide: Option<bool>,
    /// By its name in [`Choices`].
    pub zone: Option<String>,
    pub daylight_saving: bool,
    pub day_of_24_hours: bool,
    /// Whether the console begins with its first setup.
    pub first_setup: bool,
    /// Whether it starts the disc in the drive. None if it starts Media Center.
    pub start_disc: Option<bool>,
    /// Those of the dashboard.
    pub sounds: bool,
}

/// What of it to change.
#[derive(Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Change {
    pub language: Option<u8>,
    pub country: Option<u8>,
    pub size: Option<String>,
    pub wide: Option<bool>,
    pub zone: Option<String>,
    pub daylight_saving: Option<bool>,
    pub day_of_24_hours: Option<bool>,
    pub first_setup: Option<bool>,
    pub start_disc: Option<bool>,
    pub sounds: Option<bool>,
}

/// What there is to choose from, in the dashboard's order and with its names.
#[derive(Debug, Serialize)]
pub struct Choices {
    pub languages: Vec<(u8, &'static str)>,
    pub countries: Vec<(u8, &'static str)>,
    pub sizes: Vec<String>,
    pub zones: Vec<String>,
}

pub fn choices() -> Choices {
    Choices {
        languages: LANGUAGES.into(),
        countries: COUNTRIES.into(),
        sizes: SIZES.iter().map(name).collect(),
        zones: zone::all().map(|z| z.name()).collect(),
    }
}

fn name(&(width, height, _): &(u16, u16, bool)) -> String {
    format!("{width} x {height}")
}

/// The settings of the console that `cfg` starts, which has to be off for a change.
pub fn read(cfg: &BootConfig) -> Result<Options, String> {
    Record::open(cfg).map(|r| r.options())
}

pub fn change(cfg: &BootConfig, change: &Change) -> Result<(), String> {
    let mut r = Record::open(cfg)?;
    r.change(change)?;
    if change.first_setup == Some(false) {
        r.answer_setup(cfg.region);
    }
    r.save()
}

/// What a console with a system update starts with, and what is wrong with the
/// file.
pub(crate) fn of_update(cfg: &BootConfig, file: &Path) -> Result<(Settings, Option<String>), String> {
    match std::fs::read(file) {
        Ok(kept) => {
            let (settings, whole) = settings::read(&kept);
            Ok((settings, (!whole).then(|| format!("{} is damaged", file.display()))))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok((if cfg.skip_setup { ready(cfg.region) } else { Settings::new() }, None)),
        Err(e) => Err(format!("{}: {e}", file.display())),
    }
}

/// Those of a new console that goes straight to its dashboard, with this computer's
/// time zone.
fn ready(region: Region) -> Settings {
    let mut r = Record::Update { file: PathBuf::new(), settings: Settings::new() };
    if let Some((zone, changes)) = zone::local() {
        r.set_zone(&zone);
        r.flag(flag::NO_DAYLIGHT_SAVING, !changes);
    }
    r.flag(flag::SET_UP, true);
    r.answer_setup(region);
    let Record::Update { settings, .. } = r else { unreachable!() };
    settings
}

enum Record {
    Update { file: PathBuf, settings: Settings },
    Nand(flash::Record),
}

impl Record {
    fn open(cfg: &BootConfig) -> Result<Record, String> {
        let file = cfg.settings.as_deref().ok_or("This console keeps no settings.")?;
        if cfg.update.is_none() {
            return flash::Record::open(cfg).map(Record::Nand);
        }
        let (settings, damaged) = of_update(cfg, file)?;
        let places = [LANGUAGE, VIDEO, FLAGS, COUNTRY, SCREEN].into_iter().chain(ZONE);
        let odd = |p: Place| settings.get(&(USER, p.number)).is_some_and(|v| v.len() != p.bytes);
        if damaged.is_some() || places.into_iter().any(odd) {
            return Err(format!("{} is damaged. Delete it to start with new settings.", file.display()));
        }
        Ok(Record::Update { file: file.to_owned(), settings })
    }

    /// None if it was never set.
    fn get(&self, p: Place) -> Option<u32> {
        let value = match self {
            Record::Update { settings, .. } => settings.get(&(USER, p.number))?,
            Record::Nand(r) => &r.bytes()[p.at..p.at + p.bytes],
        };
        Some(value.iter().fold(0, |n, &b| n << 8 | b as u32))
    }

    fn put(&mut self, p: Place, value: u32) {
        let value = &value.to_be_bytes()[4 - p.bytes..];
        match self {
            Record::Update { settings, .. } => drop(settings.insert((USER, p.number), value.to_vec())),
            Record::Nand(r) => r.put(p.at, value),
        }
    }

    fn flags(&self) -> u32 {
        self.get(FLAGS).unwrap_or(0)
    }

    fn flag(&mut self, which: u32, on: bool) {
        let old = self.flags();
        let new = if on { old | which } else { old & !which };
        if new != old {
            self.put(FLAGS, new);
        }
    }

    fn set_zone(&mut self, zone: &zone::Zone) {
        ZONE.into_iter().zip(zone.settings()).for_each(|(p, value)| self.put(p, value));
    }

    fn size(&self) -> Option<&'static (u16, u16, bool)> {
        // Our kernel takes 1280x720 until a size is chosen.
        let size = self.get(SCREEN).unwrap_or(1280 << 16 | 720);
        // 1080 lines are kept as less than none (observed).
        let (width, height) = ((size >> 16) as u16, (size as i16).unsigned_abs());
        SIZES.iter().find(|s| (s.0, s.1) == (width, height))
    }

    fn options(&self) -> Options {
        let known = |p, all: &[(u8, &str)]| self.get(p).and_then(|v| all.iter().find(|a| a.0 as u32 == v)).map(|a| a.0);
        let zone = ZONE.map(|p| self.get(p));
        let size = self.size();
        let on = |flag| self.flags() & flag != 0;
        Options {
            language: known(LANGUAGE, &LANGUAGES),
            country: known(COUNTRY, &COUNTRIES),
            size: size.map(name),
            wide: size.filter(|s| !s.2).map(|_| self.get(VIDEO).unwrap_or(0) & WIDE != 0),
            zone: zone::all().find(|z| z.settings().map(Some) == zone).map(|z| z.name()),
            daylight_saving: !on(flag::NO_DAYLIGHT_SAVING),
            day_of_24_hours: on(flag::DAY_OF_24_HOURS),
            first_setup: !on(flag::SET_UP),
            start_disc: Some(on(flag::START_DISC)).filter(|&disc| disc || !on(flag::START_MEDIA_CENTER)),
            sounds: !on(flag::NO_SOUNDS),
        }
    }

    /// Nothing is changed if anything is not a choice.
    fn change(&mut self, c: &Change) -> Result<(), String> {
        let known = |v: Option<u8>, all: &[(u8, &str)]| v.is_none_or(|v| all.iter().any(|a| a.0 == v));
        if !known(c.language, &LANGUAGES) || !known(c.country, &COUNTRIES) {
            return Err("The console does not know this language or country.".into());
        }
        let size = c.size.as_ref().map(|wanted| SIZES.iter().find(|s| name(s) == *wanted).ok_or(format!("{wanted} is no size.")));
        let zone = c.zone.as_ref().map(|wanted| zone::all().find(|z| z.name() == *wanted).ok_or(format!("{wanted} is no time zone.")));
        let (size, zone) = (size.transpose()?, zone.transpose()?);
        if let Some(language) = c.language {
            self.put(LANGUAGE, language as u32);
        }
        if let Some(country) = c.country {
            self.put(COUNTRY, country as u32);
        }
        if let Some(&(width, height, _)) = size {
            let lines = if height == 1080 { -1080 } else { height as i16 };
            self.put(SCREEN, (width as u32) << 16 | lines as u16 as u32);
        }
        if let Some(wide) = c.wide {
            let old = self.get(VIDEO).unwrap_or(0);
            self.put(VIDEO, if wide { old | WIDE } else { old & !WIDE });
        }
        if let Some(zone) = zone {
            self.set_zone(&zone);
        }
        if c.start_disc.is_some() {
            self.flag(flag::START_MEDIA_CENTER, false);
        }
        if c.first_setup == Some(true) {
            self.flag(flag::ANSWERED, false);
        }
        let flags = [
            (flag::NO_DAYLIGHT_SAVING, c.daylight_saving.map(|on| !on)),
            (flag::DAY_OF_24_HOURS, c.day_of_24_hours),
            (flag::SET_UP, c.first_setup.map(|on| !on)),
            (flag::START_DISC, c.start_disc),
            (flag::NO_SOUNDS, c.sounds.map(|on| !on)),
        ];
        for (which, on) in flags {
            if let Some(on) = on {
                self.flag(which, on);
            }
        }
        Ok(())
    }

    /// Choose the language and country that the first setup would offer first, if
    /// none are chosen (observed for each region). Without them, the console goes by
    /// its region, and that may be the one of a disc.
    fn answer_setup(&mut self, region: Region) {
        let (language, country) = match region {
            Region::Free | Region::NorthAmerica => (1, 103),
            Region::Europe => (1, 35),
            Region::Australia => (1, 6),
            Region::Japan => (2, 53),
            Region::Korea => (7, 56),
        };
        for (place, first) in [(LANGUAGE, language), (COUNTRY, country)] {
            if self.get(place).unwrap_or(0) == 0 {
                self.put(place, first);
            }
        }
    }

    fn save(&self) -> Result<(), String> {
        match self {
            Record::Update { file, settings } => swap_in(file, &settings::write(settings)),
            Record::Nand(r) => r.save(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn console(name: &str) -> (PathBuf, BootConfig) {
        let dir = std::env::temp_dir().join(format!("xeos-options-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("settings.bin");
        (file.clone(), BootConfig { update: Some(dir.join("update.zip")), settings: Some(file), ..Default::default() })
    }

    fn kept(file: &Path) -> Settings {
        let (settings, whole) = settings::read(&std::fs::read(file).unwrap());
        assert!(whole);
        settings
    }

    fn everything() -> Change {
        Change {
            language: Some(3),
            country: Some(24),
            size: Some("1920 x 1080".into()),
            wide: Some(true),
            zone: Some("GMT+01 Berlin".into()),
            daylight_saving: Some(false),
            day_of_24_hours: Some(true),
            first_setup: Some(false),
            start_disc: Some(true),
            sounds: Some(false),
        }
    }

    /// The bytes are those that dashboard 17559 kept.
    #[test]
    fn a_change_is_kept_as_the_dashboard_keeps_it() {
        let (file, cfg) = console("change");
        // What this knows nothing of stays: other settings, and other bits.
        let old: Settings = [((3, 0xC), vec![0, 0, 0x80, 0]), ((5, 1), vec![7; 492]), ((7, 2), vec![0, 0x3C])].into();
        std::fs::write(&file, settings::write(&old)).unwrap();
        change(&cfg, &everything()).unwrap();
        let mut all = old;
        all.extend([
            ((3, 1), vec![0xFF, 0xFF, 0xFF, 0xC4]),
            ((3, 2), b"WEST".into()),
            ((3, 3), b"WEDT".into()),
            ((3, 4), vec![10, 5, 0, 3]),
            ((3, 5), vec![3, 5, 0, 2]),
            ((3, 6), vec![0; 4]),
            ((3, 7), vec![0xFF, 0xFF, 0xFF, 0xC4]),
            ((3, 9), vec![0, 0, 0, 3]),
            ((3, 0xA), vec![0, 1, 0, 0]),
            ((3, 0xC), vec![0, 0, 0xA1, 0x4A]),
            ((3, 0xE), vec![24]),
            ((3, 0x13), vec![0x07, 0x80, 0xFB, 0xC8]),
        ]);
        assert_eq!(kept(&file), all);
        let expected = Options {
            language: Some(3),
            country: Some(24),
            size: Some("1920 x 1080".into()),
            wide: None,
            zone: Some("GMT+01 Berlin".into()),
            daylight_saving: false,
            day_of_24_hours: true,
            first_setup: false,
            start_disc: Some(true),
            sounds: false,
        };
        assert_eq!(read(&cfg), Ok(expected));

        change(&cfg, &Change { first_setup: Some(true), size: Some("640 x 480".into()), ..Default::default() }).unwrap();
        let now = read(&cfg).unwrap();
        assert_eq!((now.first_setup, now.wide, now.language), (true, Some(true), Some(3)));
        assert_eq!(kept(&file)[&(3, 0xC)], [0, 0, 0x21, 0x0A], "the whole setup, not its last page alone");
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn starting_the_disc_once_does_not_change_what_was_chosen() {
        let with = |flags: u32| -> Settings { [((3, 0xC), flags.to_be_bytes().into()), ((3, 9), vec![0, 0, 0, 3])].into() };
        for (chosen, given) in [(0x40, 0x2040), (0x2040, 0x2040), (0x2_0040, 0x2040)] {
            let mut settings = with(chosen);
            let start = StartDisc::in_update(&mut settings).unwrap();
            assert_eq!(settings, with(given));
            let saved = |flags| settings::read(&start.of_update(settings::write(&with(flags)))).0;
            assert_eq!(saved(given | 8), with(chosen | 8), "with what else has changed");
            assert_eq!([saved(0x40), saved(0x2_0040)], [with(0x40), with(0x2_0040)], "chosen in the dashboard meanwhile");
        }
        assert!(StartDisc::in_update(&mut Settings::new()).is_some());
        assert!(StartDisc::in_update(&mut [((3, 0xC), vec![1])].into()).is_none());
    }

    #[test]
    fn a_console_that_starts_media_center_can_go_back_to_the_dashboard() {
        let (file, cfg) = console("media");
        std::fs::write(&file, settings::write(&[((3, 0xC), vec![0, 2, 0, 0])].into())).unwrap();
        assert_eq!(read(&cfg).unwrap().start_disc, None);
        change(&cfg, &Change { start_disc: Some(false), ..Default::default() }).unwrap();
        assert_eq!(read(&cfg).unwrap().start_disc, Some(false));
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_new_console_goes_straight_to_the_dashboard_if_it_is_to() {
        let (file, mut cfg) = console("new");
        let new = read(&cfg).unwrap();
        assert_eq!((new.language, new.country, new.size.as_deref(), new.zone), (None, None, Some("1280 x 720"), None));
        assert!(new.first_setup && new.sounds && new.daylight_saving && new.start_disc == Some(false));
        cfg.skip_setup = true;
        let here = zone::local().map(|(z, _)| z.name());
        for (region, language, country) in [(Region::Free, 1, 103), (Region::Japan, 2, 53)] {
            cfg.region = region;
            let new = read(&cfg).unwrap();
            assert_eq!((new.first_setup, new.language, new.country), (false, Some(language), Some(country)));
            assert_eq!(new.zone, here);
        }
        assert!(!file.exists(), "reading keeps nothing");

        // Who wants the setup can have it, and without it what was chosen stays.
        change(&cfg, &Change { first_setup: Some(true), language: Some(3), ..Default::default() }).unwrap();
        assert!(read(&cfg).unwrap().first_setup);
        change(&cfg, &Change { first_setup: Some(false), ..Default::default() }).unwrap();
        let now = read(&cfg).unwrap();
        assert_eq!((now.first_setup, now.language, now.country, now.zone), (false, Some(3), Some(53), here));
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }

    #[test]
    fn damaged_settings_and_what_is_no_choice_change_nothing() {
        let (file, cfg) = console("damaged");
        let good = settings::write(&[((3, 9), vec![0, 0, 0, 1]), ((3, 0xC), vec![0; 4])].into());
        let longer = settings::write(&[((3, 9), vec![0; 5])].into());
        for bad in [&good[..good.len() - 1], &[&good[..], &[1]].concat(), b"something else", &longer] {
            std::fs::write(&file, bad).unwrap();
            assert!(read(&cfg).is_err_and(|e| e.contains("damaged")));
            assert!(change(&cfg, &everything()).is_err());
            assert_eq!(std::fs::read(&file).unwrap(), bad);
        }
        std::fs::write(&file, &good).unwrap();
        let wrong = [
            Change { language: Some(10), ..everything() },
            Change { country: Some(0), ..everything() },
            Change { size: Some("1281 x 720".into()), ..everything() },
            Change { zone: Some("GMT+01 Atlantis".into()), ..everything() },
        ];
        for w in wrong {
            assert!(change(&cfg, &w).is_err());
        }
        assert_eq!(std::fs::read(&file).unwrap(), good);
        std::fs::remove_dir_all(file.parent().unwrap()).unwrap();
    }
}
