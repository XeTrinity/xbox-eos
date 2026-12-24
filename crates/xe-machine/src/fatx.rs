//! The storage volume of a hard drive: making it, reading it and adding files.
//! Nothing in the volume refers to a new file until [`Volume::commit`], so a
//! copy that is cut short leaves the drive as it was.

use std::collections::BTreeMap;
use std::io::{Error, ErrorKind, Result, Write};

use crate::disk_image::{DiskImage, SECTOR};

/// Where the volume with games and profiles starts, in bytes.
pub const STORAGE: u64 = 0x1_30EB_0000;
const PAGE: u64 = 4096;
const ENTRY: usize = 64;
const DIRECTORY: u8 = 0x10;
const LAST: u32 = 0xFFFF_FFFF;
/// Volumes with fewer clusters have two byte table entries.
const WIDE: u64 = 0xFFF0;
/// 2008-01-01, for files that come without a date.
pub const SOME_DAY: [u8; 12] = [0x38, 0x21, 0, 0, 0x38, 0x21, 0, 0, 0x38, 0x21, 0, 0];

/// A file or directory.
#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub name: String,
    pub directory: bool,
    /// Bytes, 0 for a directory.
    pub size: u32,
    first: u32,
    depth: u8,
}

/// Deeper than any path the console allows: a damaged directory can hold
/// itself.
const DEEP: u8 = 24;

struct Layout {
    /// Bytes of the table.
    table: u64,
    data: u64,
    /// Entries of the table that stand for something.
    entries: usize,
}

impl Layout {
    fn new(disk: &DiskImage, base: u64, cluster: usize) -> Option<Layout> {
        let size = (disk.sectors * SECTOR as u64).saturating_sub(base);
        let count = size / cluster as u64;
        let table = (count * 4).next_multiple_of(PAGE);
        let entries = 1 + (size.checked_sub(PAGE + table)? / cluster as u64) as usize;
        (count >= WIDE).then_some(Layout { table, data: base + PAGE + table, entries })
    }
}

/// Whether the console finds storage on the drive.
pub fn formatted(disk: &mut DiskImage) -> bool {
    let mut h = [0; SECTOR];
    disk.read(STORAGE / SECTOR as u64, &mut h).is_ok() && &h[..4] == b"XTAF"
}

/// Do what the console does for "Format" in its storage settings: an empty
/// volume with the drive's name in a file. What was there is lost.
pub fn format(disk: &mut DiskImage) -> Result<()> {
    const CLUSTER: usize = 0x4000;
    const NAME: &str = "\u{FEFF}Hard Drive";
    let l = Layout::new(disk, STORAGE, CLUSTER).ok_or_else(|| invalid("the hard drive is too small for the console".into()))?;
    let base = STORAGE / SECTOR as u64;
    // Not a volume until everything else is there.
    disk.write(base, &[0; SECTOR])?;
    let mut part = vec![0; 1 << 20];
    for at in (0..l.table).step_by(part.len()) {
        let part = &mut part[..(l.table - at).min(1 << 20) as usize];
        let sector = (STORAGE + PAGE + at) / SECTOR as u64;
        disk.read(sector, part)?;
        // A new drive stays a small file this way.
        if part.iter().any(|&b| b != 0) {
            part.fill(0);
            disk.write(sector, part)?;
        }
    }
    let mut table = [0; SECTOR];
    table[..8].copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xF8, 0xFF, 0xFF, 0xFF, 0xFF]);
    disk.write(base + PAGE / SECTOR as u64, &table)?;
    disk.write(l.data / SECTOR as u64, &[0xFF; CLUSTER])?;
    disk.flush()?;
    let mut header = [0xFF; PAGE as usize];
    header[..4].copy_from_slice(b"XTAF");
    header[4..8].copy_from_slice(&disk.serial[16..]);
    header[8..12].copy_from_slice(&((CLUSTER / SECTOR) as u32).to_be_bytes());
    header[12..18].copy_from_slice(&[0, 0, 0, 1, 0, 0]);
    disk.write(base, &header)?;
    let mut v = Volume::open(disk, STORAGE)?;
    let name: Vec<u8> = NAME.encode_utf16().flat_map(u16::to_be_bytes).collect();
    v.add_file(1, "name.txt", &name, &SOME_DAY)?;
    v.commit()
}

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
        let mut h = [0; SECTOR];
        disk.read(base / SECTOR as u64, &mut h)
            .ok()
            .filter(|_| &h[..4] == b"XTAF")
            .ok_or_else(|| invalid("the hard drive is not formatted".into()))?;
        let cluster = be32(&h, 8) as usize * SECTOR;
        let good = cluster.is_power_of_two() && cluster >= PAGE as usize && be32(&h, 12) == 1;
        let Layout { table, data, entries } = Some(cluster)
            .filter(|_| good)
            .and_then(|c| Layout::new(disk, base, c))
            .ok_or_else(|| invalid("the hard drive's storage has a layout that is not supported".into()))?;
        let mut raw = vec![0; table as usize];
        disk.read((base + PAGE) / SECTOR as u64, &mut raw)?;
        let fat = raw.chunks_exact(4).take(entries).map(|e| be32(e, 0)).collect();
        Ok(Volume { disk, base, data, cluster, fat, search: 2, changed: BTreeMap::new() })
    }

    pub fn free_bytes(&self) -> u64 {
        self.fat[1..].iter().filter(|&&e| e == 0).count() as u64 * self.cluster as u64
    }

    pub fn bytes(&self) -> u64 {
        (self.fat.len() - 1) as u64 * self.cluster as u64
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

    fn items(&mut self, dir: u32, depth: u8) -> Result<Vec<Item>> {
        if depth > DEEP {
            return Err(invalid("the hard drive's directories are damaged".into()));
        }
        let clusters = self.directory(dir)?;
        let entries = clusters.iter().flat_map(|(_, bytes)| bytes.chunks_exact(ENTRY)).take_while(|e| !matches!(e[0], 0 | 0xFF));
        Ok(entries
            .filter_map(|e| {
                let name = String::from_utf8_lossy(entry_name(e)?).into_owned();
                Some(Item { name, directory: e[1] & DIRECTORY != 0, size: be32(e, 48), first: be32(e, 44), depth })
            })
            .collect())
    }

    fn find(&mut self, dir: u32, name: &str) -> Result<Option<Item>> {
        Ok(self.items(dir, 0)?.into_iter().find(|i| i.name.eq_ignore_ascii_case(name)))
    }

    /// What the root holds.
    pub fn root(&mut self) -> Result<Vec<Item>> {
        self.items(1, 0)
    }

    /// What a directory holds.
    pub fn list(&mut self, dir: &Item) -> Result<Vec<Item>> {
        if dir.directory { self.items(dir.first, dir.depth + 1) } else { Ok(Vec::new()) }
    }

    /// Copy the first `len` bytes of a file, telling `progress` how many each
    /// time.
    pub fn copy(&mut self, file: &Item, len: u32, to: &mut dyn Write, mut progress: impl FnMut(usize)) -> Result<()> {
        let mut left = len.min(file.size) as usize;
        let mut at = file.first;
        let mut part = Vec::new();
        while left > 0 {
            // Neighbours together, up to a megabyte.
            let mut run = 0;
            let first = at;
            while at == first + run && (run as usize) * self.cluster < left.min(1 << 20) {
                at = self
                    .fat
                    .get(at as usize)
                    .copied()
                    .filter(|&next| first != 0 && next != 0)
                    .ok_or_else(|| invalid("the hard drive's file table is damaged".into()))?;
                run += 1;
            }
            let now = left.min(run as usize * self.cluster);
            part.resize(now.next_multiple_of(SECTOR), 0);
            self.disk.read(self.sector(first), &mut part)?;
            to.write_all(&part[..now])?;
            progress(now);
            left -= now;
        }
        Ok(())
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
        if path.len() > DEEP as usize {
            return Err(Error::new(ErrorKind::InvalidInput, format!("directories go deeper than {DEEP}")));
        }
        let mut at = 1;
        for name in path {
            at = match self.find(at, name)? {
                Some(i) if i.directory => i.first,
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
                Some(i) if i.directory => at = i.first,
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
        let mut at = (self.base + PAGE) / SECTOR as u64;
        let mut have = vec![0; 1 << 20];
        for part in self.fat.chunks(have.len() / 4) {
            let have = &mut have[..(part.len() * 4).next_multiple_of(SECTOR)];
            self.disk.read(at, have)?;
            // The rest stays unwritten, and takes no room in the file.
            if part.iter().zip(have.as_chunks().0).any(|(e, h)| e.to_be_bytes() != *h) {
                for (e, h) in part.iter().zip(have.as_chunks_mut().0) {
                    *h = e.to_be_bytes();
                }
                self.disk.write(at, have)?;
            }
            at += (have.len() / SECTOR) as u64;
        }
        self.disk.flush()?;
        let changed: Vec<_> = self.changed.iter().map(|(&c, b)| (self.sector(c), b)).collect();
        for (sector, bytes) in changed {
            self.disk.write(sector, bytes)?;
        }
        self.disk.flush()
    }
}
