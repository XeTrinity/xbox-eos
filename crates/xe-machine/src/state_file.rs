//! The file of a saved state: what kind of console it is of, the state, and a
//! checksum of all that.

use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Result, Seek, SeekFrom, Write};
use std::path::Path;

use flate2::{CrcReader, CrcWriter};
use xe_state::{State, bad};

use crate::STATE_FORMAT;

/// What a console started from. A state is only good for the same.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Nand,
    Update,
}

impl Kind {
    fn format(self) -> u64 {
        STATE_FORMAT + ((self as u64) << 32)
    }
}

/// Write a file with what `state` writes. If that fails, one that was there
/// stays as it is.
pub fn save(path: &Path, kind: Kind, state: impl FnOnce(&mut dyn Write) -> Result<()>) -> Result<()> {
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
    let file = File::create(&part)?;
    let saved = write(file, kind, state).and_then(|()| std::fs::rename(&part, path));
    if saved.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    saved
}

fn write(file: File, kind: Kind, state: impl FnOnce(&mut dyn Write) -> Result<()>) -> Result<()> {
    let mut w = BufWriter::with_capacity(1 << 20, CrcWriter::new(file));
    kind.format().save(&mut w)?;
    state(&mut w)?;
    w.flush()?;
    let sum = w.get_ref().crc().sum();
    sum.save(&mut w)?;
    w.flush()
}

/// Have `state` read what the one of [`save`] wrote.
pub fn load(path: &Path, kind: Kind, state: impl FnOnce(&mut dyn Read) -> Result<()>) -> Result<()> {
    let mut file = File::open(path)?;
    let mut format = 0u64;
    format.load(&mut file).map_err(|_| bad("the file is damaged"))?;
    if format != kind.format() {
        return Err(bad(match kind {
            Kind::Nand if format == Kind::Update.format() => "made with a console that started from a system update",
            Kind::Update if format == Kind::Nand.format() => "made with a console that started from a NAND dump",
            _ => "made by another version",
        }));
    }
    // What follows is trusted: lengths and indices in it are not checked again.
    if !is_whole(&mut file)? {
        return Err(bad("the file is damaged"));
    }
    file.seek(SeekFrom::Start(size_of_val(&format) as u64))?;
    state(&mut BufReader::with_capacity(1 << 20, file))
}

/// Whether a saved state ends with the checksum of all that is before it.
fn is_whole(file: &mut File) -> Result<bool> {
    let mut sum = 0u32;
    let Some(len) = file.metadata()?.len().checked_sub(size_of_val(&sum) as u64) else { return Ok(false) };
    file.rewind()?;
    let mut r = CrcReader::new(BufReader::with_capacity(1 << 20, Read::by_ref(file).take(len)));
    while let n @ 1.. = r.fill_buf()?.len() {
        r.consume(n);
    }
    let found = r.crc().sum();
    file.seek(SeekFrom::Start(len))?;
    sum.load(file)?;
    Ok(sum == found)
}
