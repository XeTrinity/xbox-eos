//! Host code kept from one run of the emulator to the next.
//!
//! Two files that only grow: `code` with the pieces end to end, and
//! `code.index` with a header and a [`Piece`] for each. What an emulator
//! that was killed left half written fails its checksum and counts as absent.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use sha1::{Digest, Sha1};

use crate::region::{Block, PAGE};

pub type Hash = [u8; 20];

/// Beyond this nothing is added, and the next run starts over.
const LIMIT: u64 = 1 << 30;
/// How much of `code` to hold in memory. Pieces get checked all the same.
const AHEAD: u64 = 128 << 20;
/// In the mode of a record: the piece has not been wanted yet.
const SPARE: u8 = 0x80;
/// The part of a record before the blocks.
const HEAD: usize = 20 + 20 + 8 + 4 + 8 + 1 + 2;

/// The page and the mode code was compiled for.
pub type Place = (u64, u8);

/// Where the host code for some blocks of a page is, and what it has to hash
/// to. `name` is the hash of all it was made from.
#[derive(Clone)]
pub struct Piece {
    pub name: Hash,
    check: Hash,
    at: u64,
    len: u32,
    /// Compiled in case it is wanted, which it has not been yet.
    pub spare: bool,
    blocks: Box<[(u16, u16)]>,
    /// The host code, if it was made in this run and may be wanted again.
    data: Option<Arc<[u8]>>,
}

impl Piece {
    pub fn entry(&self) -> usize {
        self.blocks[0].0 as usize
    }

    pub fn blocks(&self) -> impl Iterator<Item = Block> {
        self.blocks.iter().map(|&(start, len)| Block { start: start as usize, len: len as usize })
    }

    fn save(&self, (page, mode): Place) -> Vec<u8> {
        let mut r = Vec::with_capacity(HEAD + 4 * self.blocks.len());
        r.extend(self.name);
        r.extend(self.check);
        r.extend(self.at.to_le_bytes());
        r.extend(self.len.to_le_bytes());
        r.extend(page.to_le_bytes());
        r.push(if self.spare { mode | SPARE } else { mode });
        r.extend((self.blocks.len() as u16).to_le_bytes());
        self.blocks.iter().for_each(|b| r.extend([b.0, b.1].map(u16::to_le_bytes).concat()));
        r
    }

    /// The record at the start of `r`, and what follows it.
    fn load(r: &[u8]) -> Option<(Place, Piece, &[u8])> {
        let (head, rest) = r.split_first_chunk::<HEAD>()?;
        let n = u16::from_le_bytes(head[61..].try_into().unwrap()) as usize;
        let (blocks, rest) = rest.split_at_checked(4 * n)?;
        let half = |b: &[u8]| u16::from_le_bytes(b.try_into().unwrap());
        let piece = Piece {
            name: head[..20].try_into().unwrap(),
            check: head[20..40].try_into().unwrap(),
            at: u64::from_le_bytes(head[40..48].try_into().unwrap()),
            len: u32::from_le_bytes(head[48..52].try_into().unwrap()),
            spare: head[60] & SPARE != 0,
            blocks: blocks.chunks_exact(4).map(|b| (half(&b[..2]), half(&b[2..]))).collect(),
            data: None,
        };
        Some(((u64::from_le_bytes(head[52..60].try_into().unwrap()), head[60] & !SPARE), piece, rest))
    }

    fn sound(&self, end: u64) -> bool {
        self.at.checked_add(self.len as u64).is_some_and(|e| e <= end)
            && !self.blocks.is_empty()
            && self.blocks.iter().all(|&(start, len)| len > 0 && start as usize + len as usize <= PAGE)
    }
}

struct Files {
    code: File,
    index: File,
    /// Length of `code`.
    end: u64,
}

pub struct Cache {
    path: PathBuf,
    files: Mutex<Files>,
    /// The start of `code`.
    ahead: OnceLock<Vec<u8>>,
    /// Length of `code` when it was opened.
    old: u64,
    /// Never held while a file is used: the emulator itself waits for this.
    known: Mutex<HashMap<Place, Vec<Piece>>>,
}

impl Cache {
    /// The cache in the folder `dir`, emptied unless it was made for `id`.
    /// None if another emulator is using it.
    pub fn open(dir: &Path, id: &Hash) -> io::Result<Option<Self>> {
        std::fs::create_dir_all(dir)?;
        let open = |name| OpenOptions::new().read(true).write(true).create(true).truncate(false).open(dir.join(name));
        let (mut code, mut index) = (open("code")?, open("code.index")?);
        if index.try_lock().is_err() {
            return Ok(None);
        }
        let mut old = Vec::new();
        index.read_to_end(&mut old)?;
        let mut end = code.seek(SeekFrom::End(0))?;
        let mut known = HashMap::<_, Vec<Piece>>::new();
        if old.starts_with(id) && end < LIMIT {
            let mut left = &old[id.len()..];
            while let Some((place, piece, rest)) = Piece::load(left) {
                if piece.sound(end) {
                    // There may be a newer record for the same piece.
                    let all = known.entry(place).or_default();
                    all.retain(|p| p.name != piece.name);
                    all.push(piece);
                }
                left = rest;
            }
            index.set_len((old.len() - left.len()) as u64)?;
        } else {
            index.set_len(0)?;
            code.set_len(0)?;
            end = 0;
            index.rewind()?;
            index.write_all(id)?;
        }
        index.seek(SeekFrom::End(0))?;
        Ok(Some(Cache {
            path: dir.join("code"),
            files: Mutex::new(Files { code, index, end }),
            ahead: OnceLock::new(),
            old: end,
            known: Mutex::new(known),
        }))
    }

    fn reader(&self) -> Option<File> {
        File::open(&self.path).ok()
    }

    /// Reads what will be wanted before it is.
    pub fn read_ahead(&self) {
        let mut data = Vec::new();
        if let Some(f) = self.reader()
            && f.take(self.old.min(AHEAD)).read_to_end(&mut data).is_ok()
        {
            let _ = self.ahead.set(data);
        }
    }

    /// The address of everything there is.
    pub fn wanted(&self) -> Vec<u64> {
        let known = self.known.lock().unwrap();
        known.iter().flat_map(|(place, all)| all.iter().map(|p| place.0 + 4 * p.entry() as u64)).collect()
    }

    /// The pieces from a place that `wanted` says yes to.
    pub fn pieces(&self, place: Place, wanted: impl FnMut(&&Piece) -> bool) -> Vec<Piece> {
        self.known.lock().unwrap().get(&place).map_or(Vec::new(), |all| all.iter().filter(wanted).cloned().collect())
    }

    /// Whether getting a piece takes no reading.
    pub fn at_hand(&self, p: &Piece) -> bool {
        p.data.is_some() || self.ahead.get().is_some_and(|a| p.at + p.len as u64 <= a.len() as u64)
    }

    /// What `load` makes of a piece's data.
    /// Threads that share a `reader` would wait for each other.
    pub fn get<T>(&self, reader: &mut Option<File>, place: Place, name: &Hash, load: impl FnOnce(&[u8]) -> Option<T>) -> Option<T> {
        let (at, len, check, data) = {
            let known = self.known.lock().unwrap();
            let p = known.get(&place)?.iter().find(|p| p.name == *name)?;
            (p.at, p.len, p.check, p.data.clone())
        };
        let ahead = self.ahead.get().and_then(|a| a.get(at as usize..at as usize + len as usize));
        let mut read = Vec::new();
        let data = match data.as_deref().or(ahead) {
            Some(data) => data,
            None => {
                if reader.is_none() {
                    *reader = self.reader();
                }
                let f = reader.as_mut()?;
                read.resize(len as usize, 0);
                f.seek(SeekFrom::Start(at)).ok()?;
                f.read_exact(&mut read).ok()?;
                &read
            }
        };
        if Sha1::digest(data)[..] != check {
            self.known.lock().unwrap().get_mut(&place)?.retain(|p| p.name != *name);
            return None;
        }
        load(data)
    }

    /// Notes that a piece is no spare.
    pub fn used(&self, place: Place, name: &Hash) -> io::Result<()> {
        let mut files = self.files.lock().unwrap();
        let record = {
            let mut known = self.known.lock().unwrap();
            let piece = known.get_mut(&place).and_then(|all| all.iter_mut().find(|p| p.spare && p.name == *name));
            let Some(p) = piece else { return Ok(()) };
            p.spare = false;
            p.save(place)
        };
        files.index.write_all(&record)
    }

    pub fn put(&self, place: Place, name: Hash, spare: bool, blocks: &[Block], data: &[u8]) -> io::Result<()> {
        let check = Sha1::digest(data).into();
        let mut files = self.files.lock().unwrap();
        let there = self.known.lock().unwrap().get(&place).is_some_and(|all| all.iter().any(|p| p.name == name));
        if files.end >= LIMIT || there {
            return Ok(());
        }
        let at = files.end;
        files.code.seek(SeekFrom::Start(at))?;
        files.code.write_all(data)?;
        files.end += data.len() as u64;
        let blocks = blocks.iter().map(|b| (b.start as u16, b.len as u16)).collect();
        let len = data.len() as u32;
        let data = (!spare && files.end <= AHEAD).then(|| data.into());
        let piece = Piece { name, check, at, len, spare, blocks, data };
        files.index.write_all(&piece.save(place))?;
        self.known.lock().unwrap().entry(place).or_default().push(piece);
        Ok(())
    }
}
