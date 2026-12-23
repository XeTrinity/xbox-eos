//! Host code kept from one run of the emulator to the next.
//!
//! Two files that only grow: `code` with the pieces end to end, and
//! `code.index` with a header and a [`Record`] for each. What an emulator
//! that was killed left half written fails its checksum and counts as absent.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

use sha1::{Digest, Sha1};

pub type Hash = [u8; 20];

/// Beyond this nothing is added, and the next run starts over.
const LIMIT: u64 = 1 << 30;
const RECORD: usize = 20 + 20 + 8 + 4 + 4;

/// Where a piece is, and what it has to hash to.
#[derive(Clone, Copy)]
struct Record {
    check: Hash,
    at: u64,
    len: u32,
    /// Where [`Jit`](crate::Jit) counts how often it is wanted.
    heat: u32,
}

pub struct Cache {
    code: File,
    index: File,
    /// Length of `code`.
    end: u64,
    known: HashMap<Hash, Record>,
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
        let mut known = HashMap::new();
        if old.starts_with(id) && end < LIMIT {
            let (records, _) = old[id.len()..].as_chunks::<RECORD>();
            for r in records {
                let record = Record {
                    check: r[20..40].try_into().unwrap(),
                    at: u64::from_le_bytes(r[40..48].try_into().unwrap()),
                    len: u32::from_le_bytes(r[48..52].try_into().unwrap()),
                    heat: u32::from_le_bytes(r[52..].try_into().unwrap()),
                };
                if record.at.checked_add(record.len as u64).is_some_and(|e| e <= end) {
                    known.insert(r[..20].try_into().unwrap(), record);
                }
            }
            let whole = id.len() + records.len() * RECORD;
            index.set_len(whole as u64)?;
        } else {
            index.set_len(0)?;
            code.set_len(0)?;
            end = 0;
            index.rewind()?;
            index.write_all(id)?;
        }
        index.seek(SeekFrom::End(0))?;
        Ok(Some(Cache { code, index, end, known }))
    }

    /// The place in [`Record::heat`] of everything there is.
    pub fn wanted(&self) -> impl Iterator<Item = usize> {
        self.known.values().map(|r| r.heat as usize)
    }

    pub fn get(&mut self, key: &Hash) -> Option<Vec<u8>> {
        let r = *self.known.get(key)?;
        let mut data = vec![0; r.len as usize];
        self.code.seek(SeekFrom::Start(r.at)).ok()?;
        self.code.read_exact(&mut data).ok()?;
        if Sha1::digest(&data)[..] != r.check {
            self.known.remove(key);
            return None;
        }
        Some(data)
    }

    pub fn put(&mut self, key: Hash, heat: usize, data: &[u8]) -> io::Result<()> {
        if self.end >= LIMIT || self.known.contains_key(&key) {
            return Ok(());
        }
        let r = Record { check: Sha1::digest(data).into(), at: self.end, len: data.len() as u32, heat: heat as u32 };
        self.code.seek(SeekFrom::Start(r.at))?;
        self.code.write_all(data)?;
        self.end += data.len() as u64;
        let mut record = [0; RECORD];
        record[..20].copy_from_slice(&key);
        record[20..40].copy_from_slice(&r.check);
        record[40..48].copy_from_slice(&r.at.to_le_bytes());
        record[52..].copy_from_slice(&r.heat.to_le_bytes());
        record[48..52].copy_from_slice(&r.len.to_le_bytes());
        self.index.write_all(&record)?;
        self.known.insert(key, r);
        Ok(())
    }
}
