//! Microsoft's system updates for USB sticks, which a console can start from
//! instead of a NAND dump. Each is a ZIP file in the user's folder, named after
//! its dashboard.

use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use serde::Serialize;
use sha2::{Digest, Sha256};
use xe_kernel::update::{self, Update};

/// An update that Microsoft has for download.
pub struct Offer {
    pub dashboard: u16,
    pub bytes: u64,
    /// Where it is on Microsoft's server.
    folder: &'static str,
    /// The digest of the file as it came from there in December 2026.
    sha256: &'static str,
}

impl Offer {
    pub fn address(&self) -> String {
        format!("https://download.microsoft.com/download/{}/SystemUpdate_{}_USB.zip", self.folder, self.dashboard)
    }
}

const fn offer(dashboard: u16, bytes: u64, folder: &'static str, sha256: &'static str) -> Offer {
    Offer { dashboard, bytes, folder, sha256 }
}

/// All that are known to be there still, the newest first.
#[rustfmt::skip]
pub const OFFERS: [Offer; 12] = [
    offer(17559, 115_992_188, "8/f/4/8f456817-e264-4207-9b95-6efc990fee98", "38885a3ab6b9854fb4fa31d5ddf21a4fddfd4cfb25e219060cfb0c2fb31f208f"),
    offer(17526, 115_982_292, "F/F/4/FF41F147-CE31-4665-A71B-83F00C0940B8", "85f2db35361f0c2334ccff3b2f9834c3a082427eb297451e85ca73481a5a245d"),
    offer(17511, 115_984_086, "D/E/F/DEF05D37-65B5-4EB4-8E1C-EC9B8AB21A32", "4616b3266442b3718b4f21586577ac94ccdfec5edf69d60b1a694f5d443b467b"),
    offer(17502, 115_987_037, "3/E/B/3EBDD477-ADB7-4171-A294-AD427D169DF9", "7e2bad74ef6e70a87ee932bbb9d4f8547e57008c9e623cfeebd194dee6e448b2"),
    offer(17489, 115_987_335, "6/8/F/68FB5F1D-E0AB-4B0C-9457-DC8378ED80CA", "7e63cae9f97a1c84921e8352a1b8f7c923bf4f68c0d4e7387e455f04e0127121"),
    offer(17349, 115_137_784, "6/1/5/6152F995-A2B7-4DF7-8DE3-3DAC8E22CFC2", "a815842c368074d39646447241c6295da227d4c5dfc83ef46c33437462c74df4"),
    offer(17150, 115_061_262, "6/C/4/6C41DBB4-2670-4EFE-8347-0CE303643BE9", "6fff8c15a91f4bfe779f8a97e727dc8f950bd81e3f9d0534d48afe797f36704d"),
    offer(17148, 115_062_036, "1/E/F/1EFFD3E4-15D3-463A-A534-5A909202CE88", "e7df0454698e6686da1edfe23141354915936c0f17132b5d1ebad113960c1833"),
    offer(16767, 115_061_571, "D/3/8/D38FA512-BEC6-407C-8B4D-BCE0920D3238", "f4f337c676cec7287c4038a33fce7b4cd499bb5464921fe30fa6685a2ca77910"),
    offer(16756, 115_038_272, "B/6/9/B6917DAC-C3F2-43EE-97DC-2E19D259F4B8", "27581aad1f1057aa5f2e84bc949645fa527f4d6abe7895c778207507c7c82043"),
    offer(16747, 115_039_515, "6/8/9/68917704-C8D7-4EB0-AC87-8AAB41C4378E", "377a4842ce968e7fb756c7cad8b8773fb855a9002049c65c3dbcf6a887df8e6a"),
    offer(16547, 113_161_740, "6/8/9/68917704-C8D7-4EB0-AC87-8AAB41C4378E", "a4c8eec45f7347aa7fe5e4f7cacaffc7a8ce53018fa1658bb3ee5d902aa489f8"),
];

/// An update that is in the user's folder or can be downloaded.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Version {
    pub dashboard: u16,
    pub bytes: u64,
    pub here: bool,
    pub offered: bool,
}

fn folder(home: &Path) -> PathBuf {
    home.join("updates")
}

pub fn file(home: &Path, dashboard: u16) -> PathBuf {
    folder(home).join(format!("{dashboard}.zip"))
}

/// The newest first.
pub fn list(home: &Path) -> Vec<Version> {
    let mut all: Vec<Version> =
        OFFERS.iter().map(|o| Version { dashboard: o.dashboard, bytes: o.bytes, here: false, offered: true }).collect();
    for e in std::fs::read_dir(folder(home)).into_iter().flatten().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(dashboard) = name.strip_suffix(".zip").and_then(|n| n.parse().ok()) else { continue };
        match all.iter_mut().find(|v| v.dashboard == dashboard) {
            Some(v) => v.here = true,
            None => all.push(Version { dashboard, bytes: e.metadata().map_or(0, |m| m.len()), here: true, offered: false }),
        }
    }
    all.sort_by_key(|v| std::cmp::Reverse(v.dashboard));
    all
}

/// Whether a file is to be added as an update, also if it is damaged.
pub fn is_update(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) || update::may_be_update(path)
}

/// Copy an update from anywhere to the user's folder. Tells its dashboard.
pub fn add(home: &Path, from: &Path) -> Result<u16, String> {
    let named = |e: &dyn std::fmt::Display| format!("{}: {e}", from.display());
    if from.is_dir() {
        return Err(named(&"this is a folder. Add the ZIP file as it comes from Microsoft."));
    }
    let update = Update::open(from, None).map_err(|e| named(&e))?;
    let dashboard = (update.version >> 8) as u16;
    if !update.is_whole() && Update::open(&file(home, dashboard), None).is_ok_and(|old| old.is_whole()) {
        return Err(named(&format!(
            "this is only the package for the console's flash memory, and most text would be missing. \
             The whole update to dashboard {dashboard} is here already. It stays as it is."
        )));
    }
    write(home, dashboard, |to| std::io::copy(&mut File::open(from)?, to).map(|_| true)).map_err(|e| named(&e))?;
    Ok(dashboard)
}

/// Take in an update as it is downloaded. `progress` is told the bytes that are
/// there. False if it was told to `stop`.
pub fn receive(home: &Path, offer: &Offer, body: impl Read, stop: &AtomicBool, mut progress: impl FnMut(u64)) -> Result<bool, String> {
    // One byte more than there should be is enough to tell that it is another file.
    let mut body = body.take(offer.bytes + 1);
    let (mut digest, mut done, mut part) = (Sha256::new(), 0, vec![0; 0x1_0000]);
    write(home, offer.dashboard, |to| {
        loop {
            if stop.load(Relaxed) {
                return Ok(false);
            }
            let n = match body.read(&mut part) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            digest.update(&part[..n]);
            to.write_all(&part[..n])?;
            done += n as u64;
            progress(done);
        }
        let got = xe_crypto::hex(&digest.finalize_reset());
        if done < offer.bytes {
            Err(std::io::Error::other("the download ended early"))
        } else if !got.eq_ignore_ascii_case(offer.sha256) {
            Err(std::io::Error::other("this is not the file that Microsoft had there before, or it was damaged on the way"))
        } else {
            Ok(true)
        }
    })
    .map_err(|e| e.to_string())
}

pub fn delete(home: &Path, dashboard: u16) -> Result<(), String> {
    let file = file(home, dashboard);
    std::fs::remove_file(&file).map_err(|e| format!("{}: {e}", file.display()))
}

/// Write an update whole or not at all, which is if `fill` fails or is false.
fn write(home: &Path, dashboard: u16, fill: impl FnOnce(&mut File) -> std::io::Result<bool>) -> std::io::Result<bool> {
    std::fs::create_dir_all(folder(home))?;
    let to = file(home, dashboard);
    let part = to.with_extension("zip.part");
    let mut f = File::create(&part)?;
    let filled = fill(&mut f).and_then(|whole| f.sync_all().map(|()| whole));
    drop(f);
    let done = filled.and_then(|whole| if whole { std::fs::rename(&part, &to).map(|()| true) } else { Ok(false) });
    if !matches!(done, Ok(true)) {
        let _ = std::fs::remove_file(&part);
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;
    use xe_kernel::package::{DESCRIPTOR, Package};
    use xe_kernel::storage::{Res, Storage};
    use xe_kernel::xex;

    fn home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("xe-boot-updates-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    fn files(home: &Path) -> Vec<String> {
        std::fs::read_dir(folder(home)).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()
    }

    /// The digest is that of "abc" in FIPS 180-2.
    const ABC: Offer = offer(17559, 3, "", "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");

    #[test]
    fn a_download_is_kept_only_if_it_is_whole_and_the_right_one() {
        let home = home("receive");
        let go_on = AtomicBool::new(false);
        for wrong in ["", "ab", "abd", "abcd"] {
            assert!(receive(&home, &ABC, wrong.as_bytes(), &go_on, |_| ()).is_err(), "{wrong}");
            assert_eq!(files(&home), [""; 0]);
        }
        let mut told = 0;
        assert_eq!(receive(&home, &ABC, &b"abc"[..], &go_on, |n| told = n), Ok(true));
        assert_eq!((told, files(&home)), (3, vec!["17559.zip".to_string()]));

        assert!(receive(&home, &ABC, &b"abd"[..], &go_on, |_| ()).is_err());
        assert_eq!(std::fs::read(file(&home, 17559)).unwrap(), b"abc", "a failed one leaves the one before");
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_download_can_be_stopped() {
        let home = home("stop");
        let stop = AtomicBool::new(false);
        let body = b"a".chain(&b"bc"[..]);
        assert_eq!(receive(&home, &ABC, body, &stop, |_| stop.store(true, Relaxed)), Ok(false));
        assert_eq!(files(&home), [""; 0]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn updates_in_the_folder_are_listed_with_those_to_download() {
        let home = home("list");
        assert!(list(&home).iter().all(|v| v.offered && !v.here));
        std::fs::create_dir_all(folder(&home)).unwrap();
        for name in ["17559.zip", "9199.zip", "17502.zip.part", "notes.txt"] {
            std::fs::write(folder(&home).join(name), "12345").unwrap();
        }
        let all = list(&home);
        assert_eq!(all.len(), OFFERS.len() + 1);
        assert!(all.is_sorted_by_key(|v| std::cmp::Reverse(v.dashboard)));
        let here: Vec<_> = all.iter().filter(|v| v.here).map(|v| (v.dashboard, v.offered)).collect();
        assert_eq!(here, [(17559, true), (9199, false)]);
        assert_eq!(all.last().unwrap().bytes, 5);
        delete(&home, 9199).unwrap();
        assert_eq!(list(&home).len(), OFFERS.len());
        std::fs::remove_dir_all(&home).unwrap();
    }

    #[test]
    fn a_file_that_is_no_update_is_turned_down() {
        let home = home("add");
        let other = home.join("holiday.zip");
        std::fs::write(&other, "not a ZIP file").unwrap();
        assert!(add(&home, &other).unwrap_err().contains("holiday.zip"));
        assert!(add(&home, &home).unwrap_err().contains("folder"));
        assert!(add(&home, &home.join("gone.zip")).is_err());
        assert_eq!(files(&home), [""; 0]);
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// A file in memory that grows as it is written.
    struct Memory(Vec<u8>);

    impl Storage for Memory {
        fn read(&mut self, at: u64, bytes: usize) -> Res<Vec<u8>> {
            Ok(self.0[at as usize..][..bytes].to_vec())
        }
        fn write(&mut self, at: u64, data: &[u8]) -> Res<()> {
            let end = at as usize + data.len();
            self.0.resize(self.0.len().max(end), 0);
            self.0[at as usize..end].copy_from_slice(data);
            Ok(())
        }
    }

    /// The package for the flash memory of dashboard 17559, without anything
    /// that runs.
    fn package() -> Vec<u8> {
        const START: u32 = 0x1000;
        let mut system = [0u32; 0x84];
        system[..6].copy_from_slice(&[u32::from_be_bytes(*b"XEX2"), 0, 0x200, 0, 0x40, 2]);
        system[6..10].copy_from_slice(&[xex::header::FILE_FORMAT, 0x1C0, xex::header::EXECUTION, 0x1D0]);
        system[0x1C0 / 4] = 8;
        system[0x1D4 / 4] = 17559 << 8;
        let system: Vec<u8> = system.iter().flat_map(|w| w.to_be_bytes()).collect();

        let mut file = Memory(vec![0; START as usize]);
        let mut p = Package::open(&[0; DESCRIPTOR], START as u64, &mut file).unwrap();
        let i = p.create("$flash_xam.xex", false, 0, &mut file).unwrap();
        p.write(i, 0, &system, 0, &mut file).unwrap();
        p.flush(&mut file).unwrap();
        let mut file = file.0;
        file[..4].copy_from_slice(b"PIRS");
        file[0x340..0x348].copy_from_slice(&[START.to_be_bytes(), 0xB_0000u32.to_be_bytes()].concat());
        file[0x379..0x379 + DESCRIPTOR].copy_from_slice(&p.descriptor());
        file
    }

    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let n = |v: usize, bytes: usize| v.to_le_bytes()[..bytes].to_vec();
        let (mut z, mut list) = (Vec::new(), Vec::new());
        for (name, data) in files {
            let sizes = [n(data.len(), 4), n(data.len(), 4), n(name.len(), 2)].concat();
            list.extend([b"PK\x01\x02", &[0; 16][..], &sizes, &[0; 12], &n(z.len(), 4), name.as_bytes()].concat());
            z.extend([b"PK\x03\x04", &[0; 14][..], &sizes, &[0; 2], name.as_bytes(), data].concat());
        }
        let end = [n(0, 4), n(files.len(), 2), n(files.len(), 2), n(list.len(), 4), n(z.len(), 4), n(0, 2)].concat();
        [&z, &list, &b"PK\x05\x06"[..], &end].concat()
    }

    #[test]
    fn a_package_alone_does_not_replace_a_whole_update() {
        let home = home("whole");
        let (bare, whole) = (home.join("su20076000_00000000"), home.join("whole.zip"));
        std::fs::write(&bare, package()).unwrap();
        std::fs::write(&whole, zip(&[("su20076000_00000000", &package()), ("xenonsclatin.xtt", b"a font")])).unwrap();
        let kept = || std::fs::read(file(&home, 17559)).unwrap();
        for from in [&bare, &bare, &whole, &whole] {
            assert!(is_update(from));
            assert_eq!(add(&home, from), Ok(17559));
            assert_eq!(kept(), std::fs::read(from).unwrap());
        }
        assert!(add(&home, &bare).unwrap_err().contains("whole"));
        assert_eq!(kept(), std::fs::read(&whole).unwrap());
        std::fs::remove_dir_all(&home).unwrap();
    }

    /// A check with real files: XEOS_UPDATES is a folder with updates from Microsoft.
    #[test]
    #[ignore = "needs system updates"]
    fn real_updates_are_taken_in() {
        let home = home("real");
        let from = std::env::var_os("XEOS_UPDATES").expect("XEOS_UPDATES");
        for e in std::fs::read_dir(from).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "zip")) {
            let dashboard = add(&home, &e.path()).unwrap();
            let offer = OFFERS.iter().find(|o| o.dashboard == dashboard).expect("it is on the list");
            let taken = receive(&home, offer, File::open(e.path()).unwrap(), &AtomicBool::new(false), |_| ());
            assert_eq!(taken, Ok(true), "{dashboard}");
            delete(&home, dashboard).unwrap();
        }
        std::fs::remove_dir_all(&home).unwrap();
    }
}
