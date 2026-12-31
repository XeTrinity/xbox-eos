//! Microsoft's system update for USB sticks, which the user downloads from
//! xbox.com/system-update-usb: a ZIP file, or the folder in it.
//!
//! Most programs in it are plain files. Those the console keeps in its flash
//! memory are inside a signed package, which is enough to start. It has no font
//! whole, so most text is missing then without a dump.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::fonts::STAND_IN;
use crate::kernel::status;
use crate::package::{BLOCK, Package};
use crate::storage::{Res, Storage};
use crate::xex::word;

type R<T> = Result<T, String>;

const FOLDER: &str = "$SystemUpdate";
/// What the names of files for the flash memory start with in the package.
const FLASH: &str = "$flash_";
/// What installs the update. While it is in the flash memory, the console
/// starts it and not the dashboard.
const INSTALLER: [&str; 2] = ["systemupdate.xex", "systemupdate2pre.xex"];
/// The program that all others need besides the kernel, and changes to it.
const SYSTEM: &str = "xam.xex";
const SYSTEM_PATCH: &str = "xam.xexp";
/// What a signed package is for, at this place. The Xenia project calls this
/// kind an installer (`xbox.h`); in an update, only the package for the flash
/// memory is one.
const KIND: usize = 0x344;
const SYSTEM_UPDATE: u32 = 0xB_0000;

#[derive(Default)]
pub struct Update {
    /// As [`version`](crate::xex::version) has it.
    pub version: u32,
    /// By lower-case name. Those for the flash memory are in `flash`.
    pub files: BTreeMap<String, Vec<u8>>,
    pub flash: BTreeMap<String, Vec<u8>>,
    /// Which of the console's two big fonts are here, and not one in their place.
    pub own_fonts: [bool; 2],
}

impl Update {
    /// `dump` is the flash memory of any console, without spare data. Only the
    /// fonts are taken from it.
    pub fn open(path: &Path, dump: Option<&[u8]>) -> R<Self> {
        let named = |e: std::io::Error| format!("{}: {e}", path.display());
        let mut files = BTreeMap::new();
        if path.is_dir() {
            let inner = path.join(FOLDER);
            let dir = if inner.is_dir() { inner } else { path.to_owned() };
            for e in std::fs::read_dir(dir).map_err(named)? {
                let e = e.map_err(named)?;
                if e.path().is_file() {
                    files.insert(e.file_name().to_string_lossy().to_lowercase(), std::fs::read(e.path()).map_err(named)?);
                }
            }
        } else {
            let mut file = File::open(path).map_err(named)?;
            let mut data = start(&mut file).map_err(named)?.ok_or("neither a ZIP file nor the package of a system update")?;
            file.read_to_end(&mut data).map_err(named)?;
            // The package alone is what a console downloads.
            files = if is_for_flash(&data) { BTreeMap::from([(String::new(), data)]) } else { unzip(&data)? };
        }
        let packages: Vec<_> = files.extract_if(.., |_, data| is_for_flash(data)).collect();
        let packages = packages.iter().map(|(_, data)| unpack(data)).collect::<R<Vec<_>>>()?;
        let has = |p: &BTreeMap<_, _>, name| p.contains_key(&format!("{FLASH}{name}"));
        let package = packages.into_iter().max_by_key(|p| (has(p, SYSTEM), has(p, SYSTEM_PATCH)));
        let package = package.ok_or("this is not a system update: the package for the flash memory is missing")?;
        let flash = package.into_iter().filter_map(|(n, d)| Some((n.strip_prefix(FLASH)?.to_owned(), d)));
        let mut flash: BTreeMap<_, Vec<u8>> = flash.filter(|(n, _)| !INSTALLER.contains(&n.as_str())).collect();
        let own_fonts = crate::fonts::complete(&files, &mut flash, dump);
        let Some(system) = flash.get(SYSTEM) else {
            return Err(if flash.contains_key(SYSTEM_PATCH) {
                "this update only has what changed in the system library (xam.xex) since the first consoles, not all of it".into()
            } else {
                "this update has no system files. It may be the first part of one that a console downloads.".into()
            });
        };
        // So it is in all updates from 12408 to 15574.
        if crate::xex::is_locked(system)? {
            return Err("the system library (xam.xex) of this update is encrypted with a key that xbox-eos does not have".into());
        }
        let version = crate::xex::version(system)?;
        Ok(Update { version, files, flash, own_fonts })
    }

    /// The number that players know the dashboard by, such as 17559.
    pub fn dashboard(&self) -> u16 {
        (self.version >> 8) as u16
    }

    /// A program by name, wherever it is. Files outside the package are the
    /// complete ones where both exist.
    pub fn program(&self, name: &str) -> Option<&Vec<u8>> {
        let name = name.to_lowercase();
        self.files.get(&name).or_else(|| self.flash.get(&name))
    }

    /// Whether it has more than the package for the flash memory, and with it a
    /// whole font.
    pub fn is_whole(&self) -> bool {
        self.files.contains_key(STAND_IN)
    }

    /// The files outside the package, with their sizes.
    pub(crate) fn sizes(&self) -> Vec<(String, u64)> {
        self.files.iter().map(|(name, data)| (name.clone(), data.len() as u64)).collect()
    }
}

/// Whether a file could be an update, by how it starts.
pub fn may_be_update(path: &Path) -> bool {
    File::open(path).and_then(|mut f| start(&mut f)).is_ok_and(|s| s.is_some())
}

/// The start of a ZIP file or of a package for the flash memory. Any other file
/// is not read further, as it can be as large as a disc.
fn start(file: &mut impl Read) -> std::io::Result<Option<Vec<u8>>> {
    let mut start = Vec::new();
    file.take(KIND as u64 + 4).read_to_end(&mut start)?;
    Ok((start.starts_with(b"PK\x03\x04") || is_for_flash(&start)).then_some(start))
}

fn is_for_flash(file: &[u8]) -> bool {
    (file.starts_with(b"PIRS") || file.starts_with(b"LIVE")) && word(file, KIND) == Ok(SYSTEM_UPDATE)
}

fn le(data: &[u8], at: usize, bytes: usize) -> R<usize> {
    let b = at.checked_add(bytes).and_then(|end| data.get(at..end)).ok_or("the file ends early")?;
    Ok(b.iter().rev().fold(0, |v, &b| v << 8 | b as usize))
}

fn unzip(zip: &[u8]) -> R<BTreeMap<String, Vec<u8>>> {
    const END: &[u8] = b"PK\x05\x06";
    let tail = zip.len().saturating_sub(0x1_0100);
    let end = zip[tail..].windows(4).rposition(|w| w == END).ok_or("neither a ZIP file nor a folder")? + tail;
    let (count, mut at) = (le(zip, end + 10, 2)?, le(zip, end + 16, 4)?);
    let mut files = BTreeMap::new();
    for _ in 0..count {
        let (method, packed, size) = (le(zip, at + 10, 2)?, le(zip, at + 20, 4)?, le(zip, at + 24, 4)?);
        let (name, extra, comment) = (le(zip, at + 28, 2)?, le(zip, at + 30, 2)?, le(zip, at + 32, 2)?);
        let local = le(zip, at + 42, 4)?;
        let path = String::from_utf8_lossy(zip.get(at + 46..at + 46 + name).ok_or("the file ends early")?).into_owned();
        at += 46 + name + extra + comment;
        if path.ends_with('/') {
            continue;
        }
        let start = local + 30 + le(zip, local + 26, 2)? + le(zip, local + 28, 2)?;
        let data = zip.get(start..start + packed).ok_or("the file ends early")?;
        let data = match method {
            0 => data.to_vec(),
            8 => {
                let mut out = Vec::new();
                flate2::read::DeflateDecoder::new(data).take(size as u64).read_to_end(&mut out).map_err(|e| format!("{path}: {e}"))?;
                out
            }
            n => return Err(format!("{path}: packed in an unknown way ({n})")),
        };
        if data.len() != size {
            return Err(format!("{path}: the file is damaged"));
        }
        files.insert(path.rsplit(['/', '\\']).next().unwrap_or(&path).to_lowercase(), data);
    }
    Ok(files)
}

/// The files in the root folder of a package.
fn unpack(p: &[u8]) -> R<BTreeMap<String, Vec<u8>>> {
    const DESCRIPTOR: usize = 0x379;
    const DAMAGED: &str = "the package is damaged";
    let start = word(p, 0x340)?.next_multiple_of(BLOCK as u32);
    let source = &mut Whole(p);
    let descriptor = p.get(DESCRIPTOR..).and_then(|d| d.first_chunk()).ok_or(DAMAGED)?;
    let mut package = Package::open(descriptor, start as u64, source).map_err(|_| DAMAGED)?;
    let files: Vec<_> = package.list(None).filter(|e| !e.folder).map(|e| (e.name.to_lowercase(), e.size)).collect();
    let files = files.into_iter().map(|(name, size)| {
        let i = package.find(&name).flatten().ok_or(DAMAGED)?;
        Ok((name, package.read(i, 0, size as usize, source).map_err(|_| DAMAGED)?))
    });
    files.collect()
}

/// A package that is in memory, and never changes.
struct Whole<'a>(&'a [u8]);

impl Storage for Whole<'_> {
    fn read(&mut self, at: u64, bytes: usize) -> Res<Vec<u8>> {
        let part = self.0.get(at as usize..).and_then(|rest| rest.get(..bytes));
        part.map(<[u8]>::to_vec).ok_or(status::END_OF_FILE)
    }
    fn write(&mut self, _: u64, _: &[u8]) -> Res<()> {
        Err(status::WRITE_PROTECTED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ZIP file with one stored file.
    fn zip(name: &str, data: &[u8]) -> Vec<u8> {
        let n = |v: usize, bytes: usize| v.to_le_bytes()[..bytes].to_vec();
        let mut z = [b"PK\x03\x04".to_vec(), vec![0; 14], n(data.len(), 4), n(data.len(), 4), n(name.len(), 2), n(0, 2)].concat();
        z.extend(name.as_bytes());
        z.extend(data);
        let at = z.len();
        z.extend([b"PK\x01\x02".to_vec(), vec![0; 16], n(data.len(), 4), n(data.len(), 4), n(name.len(), 2), vec![0; 16]].concat());
        z.extend(name.as_bytes());
        let size = z.len() - at;
        z.extend([b"PK\x05\x06".to_vec(), n(0, 4), n(1, 2), n(1, 2), n(size, 4), n(at, 4), n(0, 2)].concat());
        z
    }

    #[test]
    fn files_are_found_by_name_without_their_folder() {
        let files = unzip(&zip("$SystemUpdate/Dash.xex", b"XEX2")).unwrap();
        assert_eq!(files["dash.xex"], b"XEX2");
    }

    /// A signed package for the flash memory with one file.
    fn package(magic: &[u8; 4], name: &str, data: &[u8]) -> Vec<u8> {
        struct File(Vec<u8>);
        impl Storage for File {
            fn read(&mut self, at: u64, bytes: usize) -> Res<Vec<u8>> {
                Whole(&self.0).read(at, bytes)
            }
            fn write(&mut self, at: u64, data: &[u8]) -> Res<()> {
                let end = at as usize + data.len();
                self.0.resize(self.0.len().max(end), 0);
                self.0[at as usize..end].copy_from_slice(data);
                Ok(())
            }
        }
        const START: u32 = 0x1000;
        let mut file = File(vec![0; START as usize]);
        let mut p = Package::open(&[0; 0x24], START as u64, &mut file).unwrap();
        let i = p.create(name, false, 0, &mut file).unwrap();
        p.write(i, 0, data, 0, &mut file).unwrap();
        p.flush(&mut file).unwrap();
        let mut file = file.0;
        file[..4].copy_from_slice(magic);
        file[0x340..0x348].copy_from_slice(&[START.to_be_bytes(), SYSTEM_UPDATE.to_be_bytes()].concat());
        file[0x379..0x379 + 0x24].copy_from_slice(&p.descriptor());
        file
    }

    /// The system layer of dashboard 17000, without anything that runs.
    fn system(encrypted: bool) -> Vec<u8> {
        const SECURITY: u32 = 0x40;
        const FORMAT: u32 = 0x1C0;
        const EXECUTION: u32 = 0x1D0;
        const HEADER: u32 = 0x200;
        let mut words = vec![0u32; HEADER as usize / 4 + 4];
        words[..6].copy_from_slice(&[u32::from_be_bytes(*b"XEX2"), 0, HEADER, 0, SECURITY, 2]);
        words[6..10].copy_from_slice(&[crate::xex::header::FILE_FORMAT, FORMAT, crate::xex::header::EXECUTION, EXECUTION]);
        words[FORMAT as usize / 4..][..2].copy_from_slice(&[8, (encrypted as u32) << 16]);
        words[EXECUTION as usize / 4 + 1] = VERSION;
        words.iter().flat_map(|w| w.to_be_bytes()).collect()
    }
    const VERSION: u32 = 17000 << 8;

    fn open(test: &str, file: &[u8]) -> R<Update> {
        let path = std::env::temp_dir().join(format!("xe-kernel-update-{test}-{}", std::process::id()));
        std::fs::write(&path, file).unwrap();
        let update = Update::open(&path, None);
        std::fs::remove_file(&path).unwrap();
        update
    }

    #[test]
    fn an_update_opens_whatever_its_package_is_called() {
        for magic in [b"PIRS", b"LIVE"] {
            let package = package(magic, "$flash_xam.xex", &system(false));
            for name in ["$SystemUpdate/su20076000_00000000", "suF58F.bin"] {
                let update = open("name", &zip(name, &package)).unwrap();
                assert_eq!((update.version, update.files.len()), (VERSION, 0), "{name}");
                assert_eq!(update.flash["xam.xex"], system(false));
            }
            assert_eq!(open("bare", &package).unwrap().version, VERSION);
        }
        let mut other = package(b"PIRS", "$flash_xam.xex", &system(false));
        other[0x344..0x348].fill(0);
        assert!(open("other", &zip("su20076000_00000000", &other)).is_err());
    }

    #[test]
    fn of_a_file_that_is_no_update_only_the_start_is_read() {
        let taken = |file: &[u8]| {
            let mut rest = file;
            (start(&mut rest).unwrap().is_some(), file.len() - rest.len())
        };
        assert_eq!(taken(&[0; 0x5000]), (false, KIND + 4));
        assert!(taken(&package(b"LIVE", "a", b"")).0 && taken(&zip("a", &[0; 0x5000])).0);
        assert!(!taken(b"").0 && !taken(b"PIRS").0);
    }

    #[test]
    fn of_several_packages_the_one_with_the_system_counts() {
        let folder = std::env::temp_dir().join(format!("xe-kernel-update-several-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let first = package(b"PIRS", "$install_pass1g.xex", b"XEX2");
        for (name, data) in [("su1", &first), ("su2", &package(b"PIRS", "$flash_xam.xex", &system(false))), ("su3", &first)] {
            std::fs::write(folder.join(name), data).unwrap();
        }
        let update = Update::open(&folder, None);
        std::fs::remove_dir_all(&folder).unwrap();
        let update = update.unwrap();
        assert_eq!((update.version, update.files.len()), (VERSION, 0));
    }

    #[test]
    fn an_update_that_cannot_start_says_why() {
        let why = |name, data: &[u8]| open("why", &package(b"PIRS", name, data)).err().unwrap();
        assert!(why("$flash_xam.xexp", b"XEX2").contains("only has what changed"));
        assert!(why("$install_pass1g.xex", b"XEX2").contains("has no system files"));
        assert!(why("$flash_xam.xex", &system(true)).contains("encrypted"));
    }

    #[test]
    fn a_damaged_file_is_an_error() {
        let z = zip("a", b"some data");
        // The last two bytes are the length of a comment.
        for end in 0..z.len() - 2 {
            assert!(unzip(&z[..end]).is_err());
        }
        assert!(unpack(b"PIRS").is_err());
        assert!(unpack(&[0xFF; 0x5000]).is_err());
    }
}
