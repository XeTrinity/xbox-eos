//! Microsoft's system update for USB sticks, which the user downloads from
//! xbox.com/system-update-usb: a ZIP file, or the folder in it.
//!
//! Most programs in it are plain files. Those the console keeps in its flash
//! memory are inside a signed package.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use crate::kernel::status;
use crate::package::{BLOCK, Package};
use crate::storage::{Res, Storage};

type R<T> = Result<T, String>;

const FOLDER: &str = "$SystemUpdate";
/// What the names of files for the flash memory start with in the package.
const FLASH: &str = "$flash_";
/// What installs the update. While it is in the flash memory, the console
/// starts it and not the dashboard.
const INSTALLER: [&str; 2] = ["systemupdate.xex", "systemupdate2pre.xex"];
/// The program that all others need besides the kernel.
const SYSTEM: &str = "xam.xex";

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
            files = unzip(&std::fs::read(path).map_err(named)?)?;
        }
        let package = files.iter().find(|(name, data)| name.starts_with("su2") && data.starts_with(b"PIRS"));
        let package = package.ok_or("this is not a system update: the package for the flash memory is missing")?;
        let flash = unpack(package.1)?.into_iter().filter_map(|(n, d)| Some((n.strip_prefix(FLASH)?.to_owned(), d)));
        let mut flash: BTreeMap<_, Vec<u8>> = flash.filter(|(n, _)| !INSTALLER.contains(&n.as_str())).collect();
        let own_fonts = crate::fonts::complete(&files, &mut flash, dump);
        let version = crate::xex::version(flash.get(SYSTEM).ok_or("this update has no xam.xex")?)?;
        Ok(Update { version, files, flash, own_fonts })
    }

    /// A program by name, wherever it is. Files outside the package are the
    /// complete ones where both exist.
    pub fn program(&self, name: &str) -> Option<&Vec<u8>> {
        let name = name.to_lowercase();
        self.files.get(&name).or_else(|| self.flash.get(&name))
    }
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
    let start = crate::xex::word(p, 0x340)?.next_multiple_of(BLOCK as u32);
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
