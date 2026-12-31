//! What a console's own files tell about it, for the user to know it by. Its serial
//! number is left out: people share pictures of their screen.

use std::path::Path;

use serde::Serialize;
use xe_kernel::update::Update;
use xe_machine::fuses;
use xe_nand::{Keys, Nand};

use crate::{BootConfig, load_keys};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct About {
    pub board: Option<&'static str>,
    pub storage: Option<String>,
    pub dashboard: Option<u16>,
    pub region: Option<&'static str>,
    pub made: Option<String>,
}

/// The board a first bootloader is for. Numbers as J-Runner with Extras lists them;
/// 9188, 9231, 10918 and 13181 were seen on dumps.
fn board(first_loader: u16) -> Option<&'static str> {
    Some(match first_loader {
        1888..=1960 | 7373..=7378 | 8192 => "Xenon",
        4540..=4590 => "Zephyr",
        5760..=5780 => "Falcon",
        6712..=6780 => "Jasper",
        9188..=9250 => "Trinity",
        10918 | 13121..=13200 => "Corona",
        16128..=16300 => "Winchester",
        _ => return None,
    })
}

/// Names as in J-Runner with Extras, written out, but for two that it has the other
/// way round: a kernel starts games that are only for Japan with 0x0101, and refuses
/// them with 0x01FE (observed).
fn region(code: [u8; 2]) -> Option<&'static str> {
    Some(match u16::from_be_bytes(code) {
        0x00FF => "North America (NTSC)",
        0x0101 | 0x01FF => "Japan (NTSC-J)",
        0x01FC => "Korea (NTSC-K)",
        0x01FE => "Asia (NTSC-J)",
        0x0201 => "Australia (PAL)",
        0x02FE => "Europe (PAL)",
        _ => return None,
    })
}

/// "August 2011" from the certificate's MM-DD-YY.
fn month(date: &[u8]) -> Option<String> {
    const MONTHS: [&str; 12] =
        ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let mut parts = std::str::from_utf8(date).ok()?.split('-').map(|p| p.parse::<usize>().ok());
    let (month, _day, year) = (parts.next()??, parts.next()??, parts.next()??);
    Some(format!("{} {}", MONTHS.get(month.checked_sub(1)?)?, 2000 + year))
}

impl About {
    pub fn of(nand: &Nand, rows: Option<&[u64; 12]>) -> About {
        let builds = |chain: &[&xe_nand::Loader]| {
            let mut all: Vec<u16> = chain.iter().filter(|l| &l.header.name == b"CF").map(|l| l.header.build).collect();
            all.dedup();
            all
        };
        let used = nand.chain.in_use(rows.map_or(0, fuses::updates));
        // With several, there is no telling which one starts.
        let dashboard = match builds(&used)[..] {
            [one] => Some(one),
            _ => None,
        };
        let vault = nand.keyvault.as_ref().and_then(|k| k.as_ref().ok()).filter(|k| k.zero_fraction() > 0.05);
        let field = |at: usize, len: usize| vault.and_then(|k| k.data.get(at..at + len));
        About {
            board: nand.chain.loaders.first().and_then(|l| board(l.header.build)),
            storage: Some(if nand.image.is_emmc() { "4 GB".into() } else { format!("{} MB", nand.image.data.len() >> 20) }),
            dashboard,
            region: field(0xC8, 2).and_then(|c| region([c[0], c[1]])),
            made: field(0x9E4, 8).and_then(month),
        }
    }

    /// A console that starts from the system update with this dashboard.
    pub fn of_update(dashboard: u16) -> About {
        About { board: None, storage: None, dashboard: Some(dashboard), region: None, made: None }
    }

    pub fn in_folder(dir: &Path) -> Option<About> {
        About::of_files(&BootConfig::in_folder(dir))
    }

    pub fn of_files(files: &BootConfig) -> Option<About> {
        if !files.complete() {
            return None;
        }
        if let Some(update) = &files.update {
            return Some(About::of_update(Update::open(update, None).ok()?.dashboard()));
        }
        let keys: Keys = load_keys(&files.keys).ok()?;
        let nand = Nand::open(std::fs::read(&files.nand).ok()?, &keys).ok()?;
        let rows = fuses::parse(&std::fs::read_to_string(&files.fuses).ok()?).ok();
        Some(About::of(&nand, rows.as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_is_read_only_if_it_is_one() {
        assert_eq!(month(b"08-21-11").as_deref(), Some("August 2011"));
        for bad in [&b"13-01-11"[..], b"00-01-11", b"\0\0\0\0\0\0\0\0", b"08-21", b"\xFF\xFE-21-11"] {
            assert_eq!(month(bad), None);
        }
    }

    #[test]
    fn a_console_that_starts_japans_games_is_japanese() {
        assert!(region([0x01, 0x01]).is_some_and(|r| r.contains("Japan")));
        assert!(region([0x01, 0xFE]).is_some_and(|r| !r.contains("Japan")));
    }

    /// A check with real files: XEOS_CONSOLE is a folder with one console's.
    #[test]
    #[ignore = "needs a console's files"]
    fn a_real_console_is_known() {
        let dir = std::env::var_os("XEOS_CONSOLE").expect("XEOS_CONSOLE");
        let a = About::in_folder(Path::new(&dir)).expect("complete");
        println!("{:?} {:?} {:?}", a.board, a.storage, a.dashboard);
        assert!(a.board.is_some() && a.dashboard.is_some() && a.region.is_some() && a.made.is_some());
    }
}
