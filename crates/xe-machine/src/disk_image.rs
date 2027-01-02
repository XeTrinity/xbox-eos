//! The file behind an emulated drive: the drive's sectors from the start of
//! the file, then one 4 KB page that marks it as made here and tells whether
//! it is a hard drive or one for USB.
//!
//! Only files with that page are ever opened for writing, so a dump of a
//! real drive (or any other file) named by mistake is refused.
//!
//! A save state is only good for the drive contents it was saved with: the
//! console keeps parts of the file system in memory. The page therefore
//! holds a generation number that changes with the first write after every
//! open and save, and a state remembers it.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind, Read, Result, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use xe_state::State;

use crate::host_file::{read_at, write_at};

pub const SECTOR: usize = 512;
const CHUNK: u64 = 4096;
const TRAILER: u64 = 4096;
const MAGIC: &[u8; 16] = b"XBOX-EOS DISK 1\n";

/// Where a drive goes. The console lays them out differently: in the other
/// place one looks unformatted, and it offers to wipe it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Hard = 0,
    Usb = 1,
}

pub struct DiskImage {
    file: Arc<File>,
    pub path: PathBuf,
    pub kind: Kind,
    pub sectors: u64,
    pub serial: [u8; 20],
    id: u64,
    generation: u64,
    /// Whether the generation still describes what a state might have saved.
    sealed: Cell<bool>,
    /// Writes since the drive was attached, when they must not reach the
    /// file.
    scratch: Option<BTreeMap<u64, Vec<u8>>>,
}

fn invalid(what: &str) -> Error {
    Error::new(ErrorKind::InvalidData, what)
}

fn unique() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::hash::RandomState::new().build_hasher().finish()
}

#[cfg(windows)]
fn make_sparse(file: &File) -> Result<()> {
    use std::os::windows::io::AsRawHandle;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::{IO::DeviceIoControl, Ioctl::FSCTL_SET_SPARSE};
    let mut n = 0;
    // SAFETY: the handle is open for the whole call and no buffers are passed.
    let ok = unsafe { DeviceIoControl(file.as_raw_handle(), FSCTL_SET_SPARSE, null(), 0, null_mut(), 0, &mut n, null_mut()) };
    if ok == 0 {
        // FAT and exFAT have no such files: there a drive would take its full size at once.
        return Err(Error::new(ErrorKind::Unsupported, "this disk has no files that grow with what is in them"));
    }
    Ok(())
}

#[cfg(not(windows))]
fn make_sparse(_: &File) -> Result<()> {
    Ok(())
}

/// The room a drive's file takes: the parts that were never written take none, but
/// count for the length that file managers show. Works while a console has the drive.
#[cfg(windows)]
pub fn on_disk(path: &Path) -> Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetCompressedFileSizeW, INVALID_FILE_SIZE};
    let name: Vec<u16> = std::path::absolute(path)?.as_os_str().encode_wide().chain([0]).collect();
    let mut high = 0;
    // SAFETY: the name ends with a zero, and both it and `high` outlive the call.
    let low = unsafe { GetCompressedFileSizeW(name.as_ptr(), &mut high) };
    // That length can also be a real one: then there is no error.
    let error = Error::last_os_error();
    if low == INVALID_FILE_SIZE && error.raw_os_error() != Some(0) { Err(error) } else { Ok((high as u64) << 32 | low as u64) }
}

#[cfg(unix)]
pub fn on_disk(path: &Path) -> Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(std::fs::metadata(path)?.blocks() * 512)
}

impl DiskImage {
    /// Make a blank hard drive. Never replaces a file.
    pub fn create(path: &Path, sectors: u64) -> Result<()> {
        Self::make(path, sectors, Kind::Hard, unique()).map(drop)
    }

    /// Make a blank USB drive, which the console formats. Never replaces a file.
    pub fn create_usb(path: &Path, sectors: u64) -> Result<()> {
        Self::make(path, sectors, Kind::Usb, unique()).map(drop)
    }

    /// Make a blank drive of another size that the console takes for this one.
    pub fn successor(&self, path: &Path, sectors: u64) -> Result<Self> {
        Self::make(path, sectors, self.kind, self.id)
    }

    fn make(path: &Path, sectors: u64, kind: Kind, id: u64) -> Result<Self> {
        let file = OpenOptions::new().read(true).write(true).create_new(true).open(path)?;
        let made = Self::fill(file, path, sectors & !(CHUNK / SECTOR as u64 - 1), kind, id);
        if made.is_err() {
            let _ = std::fs::remove_file(path);
        }
        made
    }

    fn fill(file: File, path: &Path, sectors: u64, kind: Kind, id: u64) -> Result<Self> {
        make_sparse(&file)?;
        file.set_len(sectors * SECTOR as u64 + TRAILER)?;
        let serial = format!("EOS{id:017x}").into_bytes().try_into().unwrap();
        let (path, generation, sealed) = (path.to_owned(), unique(), Cell::new(true));
        let file = Arc::new(file);
        let mut d = DiskImage { file, path, kind, sectors, serial, id, generation, sealed, scratch: None };
        d.mark()?;
        if kind == Kind::Hard {
            d.write(crate::disk::SECURITY_SECTOR, &crate::disk::security_sector(&d.serial, sectors))?;
        }
        d.file.sync_all()?;
        Ok(d)
    }

    /// Open a drive made by [`DiskImage::create`]. With `scratch`, writes
    /// are kept in memory and the file stays as it is.
    pub fn open(path: &Path, scratch: bool) -> Result<Self> {
        let file = OpenOptions::new().read(true).write(!scratch).open(path)?;
        // First, since on Windows a file that is locked cannot be read either.
        let locked = if scratch { file.try_lock_shared() } else { file.try_lock() };
        locked.map_err(|_| Error::new(ErrorKind::WouldBlock, "the drive image is in use by another emulator"))?;
        let len = file.metadata()?.len();
        let not_ours = || invalid("not a drive made by xbox-eos; refusing to use it");
        let sectors = len.checked_sub(TRAILER).filter(|n| n.is_multiple_of(CHUNK)).ok_or_else(not_ours)? / SECTOR as u64;
        let mut t = [0u8; 61];
        read_at(&file, len - TRAILER, &mut t)?;
        let word = |at: usize| u64::from_le_bytes(t[at..at + 8].try_into().unwrap());
        if &t[..16] != MAGIC || word(16) != sectors {
            return Err(not_ours());
        }
        let kind = match t[60] {
            0 => Kind::Hard,
            1 => Kind::Usb,
            _ => return Err(invalid("made by a later version of xbox-eos")),
        };
        Ok(DiskImage {
            path: path.to_owned(),
            kind,
            sectors,
            serial: t[40..60].try_into().unwrap(),
            id: word(24),
            generation: word(32),
            sealed: Cell::new(true),
            scratch: scratch.then(BTreeMap::new),
            file: Arc::new(file),
        })
    }

    /// Which drive this is and what is on it: something else once it was open
    /// elsewhere and written to there, or has lost what a scratch drive kept.
    pub fn edition(&self) -> [u64; 3] {
        [self.id, self.generation, self.scratch.as_ref().map_or(0, |kept| kept.len() as u64)]
    }

    fn mark(&mut self) -> Result<()> {
        let mut t = vec![0u8; TRAILER as usize];
        t[..16].copy_from_slice(MAGIC);
        for (at, v) in [(16, self.sectors), (24, self.id), (32, self.generation)] {
            t[at..at + 8].copy_from_slice(&v.to_le_bytes());
        }
        t[40..60].copy_from_slice(&self.serial);
        t[60] = self.kind as u8;
        write_at(&self.file, self.sectors * SECTOR as u64, &t)
    }

    fn check(&self, lba: u64, len: usize) -> Result<()> {
        if !len.is_multiple_of(SECTOR) || lba.checked_add((len / SECTOR) as u64).is_none_or(|end| end > self.sectors) {
            return Err(invalid("past the end of the drive"));
        }
        Ok(())
    }

    pub fn read(&mut self, lba: u64, out: &mut [u8]) -> Result<()> {
        out.copy_from_slice(&self.reader(lba, out.len())()?);
        Ok(())
    }

    /// What reads that many bytes, on whichever thread. It finds what was there
    /// when this was called, unless the file is written to before.
    pub fn reader(&self, lba: u64, len: usize) -> impl FnOnce() -> Result<Vec<u8>> + Send + use<> {
        let fine = self.check(lba, len);
        let from = lba.saturating_mul(SECTOR as u64);
        let kept = self.scratch.iter().flat_map(|kept| {
            let written = |(chunk, at, n, o)| kept.get(&chunk).map(|c: &Vec<u8>| (o, c[at..at + n].to_vec()));
            pieces(from, len).filter_map(written)
        });
        let (kept, file): (Vec<_>, _) = (kept.collect(), self.file.clone());
        move || {
            fine?;
            let mut out = vec![0; len];
            read_at(&file, from, &mut out)?;
            kept.iter().for_each(|(at, part)| out[*at..at + part.len()].copy_from_slice(part));
            Ok(out)
        }
    }

    pub fn write(&mut self, lba: u64, data: &[u8]) -> Result<()> {
        self.check(lba, data.len())?;
        let from = lba * SECTOR as u64;
        if let Some(kept) = &mut self.scratch {
            for (chunk, at, n, o) in pieces(from, data.len()) {
                if let std::collections::btree_map::Entry::Vacant(e) = kept.entry(chunk) {
                    let mut c = vec![0; CHUNK as usize];
                    read_at(&self.file, chunk * CHUNK, &mut c)?;
                    e.insert(c);
                }
                kept.get_mut(&chunk).unwrap()[at..at + n].copy_from_slice(&data[o..o + n]);
            }
            return Ok(());
        }
        if self.sealed.get() {
            self.generation = unique();
            self.mark()?;
            self.sealed.set(false);
        }
        write_at(&self.file, from, data)
    }

    pub fn flush(&mut self) -> Result<()> {
        self.flusher()()
    }

    pub fn flusher(&self) -> impl FnOnce() -> Result<()> + Send + use<> {
        let file = self.scratch.is_none().then(|| self.file.clone());
        move || file.map_or(Ok(()), |f| f.sync_data())
    }

    /// Exchange what was written to a scratch drive with `kept`. Before a
    /// state is loaded and after it failed, that keeps what was on the drive.
    pub fn swap_scratch(&mut self, kept: &mut BTreeMap<u64, Vec<u8>>) {
        if let Some(scratch) = &mut self.scratch {
            std::mem::swap(scratch, kept);
        }
    }
}

/// Split a byte range into (chunk, offset in it, length, offset in the
/// range).
fn pieces(from: u64, len: usize) -> impl Iterator<Item = (u64, usize, usize, usize)> {
    let mut done = 0;
    std::iter::from_fn(move || {
        let at = from + done as u64;
        let within = (at % CHUNK) as usize;
        let n = (CHUNK as usize - within).min(len - done);
        let piece = (at / CHUNK, within, n, done);
        done += n;
        (n > 0).then_some(piece)
    })
}

pub(crate) fn save(image: &Option<DiskImage>, w: &mut dyn Write) -> Result<()> {
    image.is_some().save(w)?;
    image.as_ref().map_or(Ok(()), |d| d.save(w))
}

/// What a state has of a drive.
#[derive(Default)]
pub(crate) struct Saved {
    id: u64,
    generation: u64,
    scratch: Option<BTreeMap<u64, Vec<u8>>>,
}

xe_state::state!(Saved { id, generation, scratch });

impl Saved {
    /// Whether what a state has, if anything, is of this drive, and as it is now: copies
    /// of a drive have the same ID.
    pub(crate) fn fits(saved: &Option<Saved>, image: &Option<DiskImage>) -> (bool, bool) {
        let (saved, image) = (saved.as_ref().map(|s| (s.id, s.generation)), image.as_ref().map(|d| (d.id, d.generation)));
        (saved.map(|s| s.0) == image.map(|d| d.0), saved == image)
    }
}

pub(crate) fn load(image: &mut Option<DiskImage>, r: &mut dyn Read, what: &str) -> Result<()> {
    resume(image, xe_state::read(r)?, what)
}

pub(crate) fn resume(image: &mut Option<DiskImage>, saved: Option<Saved>, what: &str) -> Result<()> {
    match (image, saved) {
        (Some(d), Some(s)) => d.resume(s, what),
        (None, None) => Ok(()),
        (None, Some(_)) => Err(xe_state::bad(&format!("made with a {what}, and there is none now"))),
        (Some(_), None) => Err(xe_state::bad(&format!("made without a {what}, so it cannot resume with one"))),
    }
}

impl State for DiskImage {
    fn save(&self, w: &mut dyn Write) -> Result<()> {
        self.sealed.set(true);
        self.id.save(w)?;
        self.generation.save(w)?;
        self.scratch.save(w)
    }
    fn load(&mut self, r: &mut dyn Read) -> Result<()> {
        self.resume(xe_state::read(r)?, "drive")
    }
}

impl DiskImage {
    fn resume(&mut self, Saved { id, generation, scratch: kept }: Saved, what: &str) -> Result<()> {
        if id != self.id {
            return Err(xe_state::bad(&format!("made with another {what}")));
        }
        if generation != self.generation {
            return Err(xe_state::bad("the drive has been written to since; use a copy of the drive made with the state"));
        }
        if kept.as_ref().is_some_and(|k| !k.is_empty()) && self.scratch.is_none() {
            return Err(xe_state::bad("made with a scratch drive (--hdd-scratch)"));
        }
        if self.scratch.is_some() {
            self.scratch = Some(kept.unwrap_or_default());
        }
        self.sealed.set(true);
        Ok(())
    }
}
