//! Adds files to the storage volume of a hard drive the console has
//! formatted. Nothing in the volume refers to a new file until
//! [`Volume::commit`], so a copy that is cut short leaves the drive as it was.

use std::collections::BTreeMap;
use std::io::{Error, ErrorKind, Result};

use crate::disk_image::{DiskImage, SECTOR};

/// Where the volume with games and profiles starts, in bytes.
pub const STORAGE: u64 = 0x1_30EB_0000;
const PAGE: u64 = 4096;
const ENTRY: usize = 64;
const DIRECTORY: u8 = 0x10;
const LAST: u32 = 0xFFFF_FFFF;
/// Volumes with fewer clusters have two byte table entries.
const WIDE: u64 = 0xFFF0;

pub struct Volume<'a> {
    disk: &'a mut DiskImage,
    base: u64,
    data: u64,
    cluster: usize,
    /// The table; entry 0 stands for the header.
    fat: Vec<u32>,
    search: usize,
    /// Changed directory clusters.
    changed: BTreeMap<u32, Vec<u8>>,
}

fn invalid(what: String) -> Error {
    Error::new(ErrorKind::InvalidData, what)
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(b[at..at + 4].try_into().unwrap())
}

fn entry_name(e: &[u8]) -> Option<&[u8]> {
    e.get(2..2 + e[0] as usize).filter(|_| (1..=42).contains(&e[0]))
}

impl<'a> Volume<'a> {
    pub fn open(disk: &'a mut DiskImage, base: u64) -> Result<Self> {
        let size = (disk.sectors * SECTOR as u64).saturating_sub(base);
        let mut h = [0; SECTOR];
        disk.read(base / SECTOR as u64, &mut h).ok().filter(|_| &h[..4] == b"XTAF")
            .ok_or_else(|| invalid("the hard drive has no storage yet; format it on the console first".into()))?;
        let cluster = be32(&h, 8) as usize * SECTOR;
        let count = if cluster.is_power_of_two() && cluster >= PAGE as usize { size / cluster as u64 } else { 0 };
        if count < WIDE || be32(&h, 12) != 1 {
            return Err(invalid("the hard drive's storage has a layout that is not supported".into()));
        }
        let table = (count * 4).next_multiple_of(PAGE);
        let mut raw = vec![0; table as usize];
        disk.read((base + PAGE) / SECTOR as u64, &mut raw)?;
        let data = base + PAGE + table;
        let usable = 1 + ((size - PAGE - table) / cluster as u64) as usize;
        let fat = raw.chunks_exact(4).take(usable).map(|e| be32(e, 0)).collect();
        Ok(Volume { disk, base, data, cluster, fat, search: 2, changed: BTreeMap::new() })
    }

    pub fn free_bytes(&self) -> u64 {
        self.fat[1..].iter().filter(|&&e| e == 0).count() as u64 * self.cluster as u64
    }

    fn sector(&self, cluster: u32) -> u64 {
        (self.data + (cluster as u64 - 1) * self.cluster as u64) / SECTOR as u64
    }

    fn allocate(&mut self) -> Result<u32> {
        let free = (self.search..self.fat.len()).find(|&i| self.fat[i] == 0);
        let c = free.ok_or_else(|| Error::new(ErrorKind::StorageFull, "the hard drive is full"))?;
        self.search = c + 1;
        self.fat[c] = LAST;
        Ok(c as u32)
    }

    fn directory(&mut self, first: u32) -> Result<Vec<(u32, Vec<u8>)>> {
        let mut out = Vec::new();
        let mut at = first;
        while at != LAST {
            let next = self.fat.get(at as usize).copied().unwrap_or(0);
            if at == 0 || next == 0 || out.len() > self.fat.len() {
                return Err(invalid("the hard drive's file table is damaged".into()));
            }
            let bytes = match self.changed.get(&at) {
                Some(b) => b.clone(),
                None => {
                    let mut b = vec![0; self.cluster];
                    self.disk.read(self.sector(at), &mut b)?;
                    b
                }
            };
            out.push((at, bytes));
            at = next;
        }
        Ok(out)
    }

    fn find(&mut self, dir: u32, name: &str) -> Result<Option<(u8, u32, u32)>> {
        for (_, bytes) in self.directory(dir)? {
            for e in bytes.chunks_exact(ENTRY) {
                if matches!(e[0], 0 | 0xFF) {
                    return Ok(None);
                }
                if entry_name(e).is_some_and(|n| n.eq_ignore_ascii_case(name.as_bytes())) {
                    return Ok(Some((e[1], be32(e, 44), be32(e, 48))));
                }
            }
        }
        Ok(None)
    }

    fn add(&mut self, dir: u32, name: &str, attributes: u8, first: u32, size: u32, dates: &[u8; 12]) -> Result<()> {
        assert!((1..=42).contains(&name.len()));
        let mut e = [0xFF; ENTRY];
        e[0] = name.len() as u8;
        e[1] = attributes;
        e[2..2 + name.len()].copy_from_slice(name.as_bytes());
        e[44..48].copy_from_slice(&first.to_be_bytes());
        e[48..52].copy_from_slice(&size.to_be_bytes());
        e[52..].copy_from_slice(dates);
        let clusters = self.directory(dir)?;
        let last = clusters.last().unwrap().0;
        for (at, mut bytes) in clusters {
            if let Some(slot) = bytes.chunks_exact_mut(ENTRY).position(|e| matches!(e[0], 0 | 0xE5 | 0xFF)) {
                bytes[slot * ENTRY..][..ENTRY].copy_from_slice(&e);
                self.changed.insert(at, bytes);
                return Ok(());
            }
        }
        let more = self.allocate()?;
        self.fat[last as usize] = more;
        let mut bytes = vec![0xFF; self.cluster];
        bytes[..ENTRY].copy_from_slice(&e);
        self.changed.insert(more, bytes);
        Ok(())
    }

    /// The first cluster of the directory at `path`, made if missing.
    pub fn make_directory(&mut self, path: &[&str], dates: &[u8; 12]) -> Result<u32> {
        let mut at = 1;
        for name in path {
            at = match self.find(at, name)? {
                Some((a, first, _)) if a & DIRECTORY != 0 => first,
                Some(_) => return Err(invalid(format!("{name} on the hard drive is not a directory"))),
                None => {
                    let new = self.allocate()?;
                    self.changed.insert(new, vec![0xFF; self.cluster]);
                    self.add(at, name, DIRECTORY, new, 0, dates)?;
                    new
                }
            };
        }
        Ok(at)
    }

    /// Whether `path` names a file or directory.
    pub fn exists(&mut self, path: &[&str]) -> Result<bool> {
        let mut at = 1;
        for (i, name) in path.iter().enumerate() {
            match self.find(at, name)? {
                Some((a, first, _)) if a & DIRECTORY != 0 => at = first,
                Some(_) => return Ok(i + 1 == path.len()),
                None => return Ok(false),
            }
        }
        Ok(true)
    }

    pub fn add_file(&mut self, dir: u32, name: &str, data: &[u8], dates: &[u8; 12]) -> Result<()> {
        let size = u32::try_from(data.len()).map_err(|_| invalid(format!("{name} is too large")))?;
        if self.find(dir, name)?.is_some() {
            return Err(Error::new(ErrorKind::AlreadyExists, format!("{name} is on the hard drive already")));
        }
        let clusters = data.len().div_ceil(self.cluster).max(1);
        let chain = (0..clusters).map(|_| self.allocate()).collect::<Result<Vec<u32>>>()?;
        for pair in chain.windows(2) {
            self.fat[pair[0] as usize] = pair[1];
        }
        let mut rest = data;
        for run in chain.chunk_by(|a, b| a + 1 == *b) {
            let (now, later) = rest.split_at(rest.len().min(run.len() * self.cluster));
            let whole = now.len() & !(SECTOR - 1);
            let sector = self.sector(run[0]);
            self.disk.write(sector, &now[..whole])?;
            if whole < now.len() {
                let mut tail = [0; SECTOR];
                tail[..now.len() - whole].copy_from_slice(&now[whole..]);
                self.disk.write(sector + (whole / SECTOR) as u64, &tail)?;
            }
            rest = later;
        }
        self.add(dir, name, 0, chain[0], size, dates)
    }

    /// Make everything added so far part of the volume.
    pub fn commit(self) -> Result<()> {
        // The table before the directories, so that no entry ever points at
        // clusters that still count as free.
        self.disk.flush()?;
        let mut raw: Vec<u8> = self.fat.iter().flat_map(|e| e.to_be_bytes()).collect();
        let at = (self.base + PAGE) / SECTOR as u64;
        let mut last = [0; SECTOR];
        let whole = raw.len() & !(SECTOR - 1);
        if whole < raw.len() {
            self.disk.read(at + (whole / SECTOR) as u64, &mut last)?;
            let have = raw.len() - whole;
            raw.extend_from_slice(&last[have..]);
        }
        self.disk.write(at, &raw)?;
        self.disk.flush()?;
        let changed: Vec<_> = self.changed.iter().map(|(&c, b)| (self.sector(c), b)).collect();
        for (sector, bytes) in changed {
            self.disk.write(sector, bytes)?;
        }
        self.disk.flush()
    }
}
