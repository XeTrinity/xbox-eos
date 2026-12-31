//! Files inside a signed package (STFS), which the Free60 wiki and the Xenia
//! project (`stfs_xbox.h`) describe.
//!
//! Its data are blocks of 4 KiB. In front of each 170 of them is a block with
//! their hashes, which also tells which block comes after each one. Above
//! these are two more levels, each block with the hashes of 170 below. The
//! first of a level comes after the first group that it is for, and all others
//! in front of theirs. Packages that can change have each block of hashes
//! twice, and use the one that was written last.
//!
//! Changes stay in memory until [`Package::flush`]. The package's header leads
//! to the old hashes until its owner has written the new descriptor there.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use xe_crypto::sha1;

use crate::kernel::status;
use crate::storage::{Res, Storage, date, fat_date, name_bytes};

pub const BLOCK: usize = 0x1000;
/// Hashes in a block, and the bytes for each: the hash, a status and the next
/// block.
const GROUP: usize = 170;
const GROUPS: usize = GROUP * GROUP;
const HASH: usize = 0x18;
const STATUS: usize = 20;
/// Bits of a status byte: the block is in use, or for a block of hashes, its
/// second copy is.
const USED: u8 = 0x80;
const SECOND_COPY: u8 = 0x40;
/// Behind the last block of a file.
const LAST: usize = 0xFF_FFFF;
/// Bits of the descriptor's flags.
const READ_ONLY: u8 = 1;
const SECOND_ROOT: u8 = 2;
/// Bytes of the descriptor.
pub const DESCRIPTOR: usize = 0x24;
/// Bytes that describe a file, and how many files a block has room for.
const ENTRY: usize = 0x40;
const ENTRIES: usize = BLOCK / ENTRY;
const LONGEST: usize = 0x28;
const OUTERMOST: u16 = 0xFFFF;
/// As many changed blocks are kept in memory at most.
const KEPT: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Entry {
    /// Empty if the entry is not used.
    pub name: String,
    pub folder: bool,
    pub size: u32,
    /// When it was made and last written to, as FAT has dates.
    dates: [u32; 2],
    /// The number of the folder it is in, or None.
    parent: Option<usize>,
    start: usize,
    /// Its blocks follow each other.
    in_a_row: bool,
}

xe_state::state!(Entry { name, folder, size, dates, parent, start, in_a_row });

/// A block of hashes.
#[derive(Default)]
struct Hashes {
    data: Vec<u8>,
    second: bool,
    changed: bool,
}

xe_state::state!(Hashes { data, second, changed });

#[derive(Default)]
pub struct Package {
    /// Where the first block is in the file.
    start: u64,
    /// How many copies there are of each block of hashes.
    copies: usize,
    second_root: bool,
    root: [u8; 20],
    pub blocks: u32,
    pub free: u32,
    entries: Vec<Entry>,
    /// The blocks with the entries.
    table: Vec<usize>,
    /// Blocks of hashes that have been read, by level and number.
    hashes: HashMap<(u32, usize), Hashes>,
    /// Blocks that are not in the file yet.
    changed: BTreeMap<usize, Vec<u8>>,
    /// The blocks of files that are in use.
    chains: HashMap<usize, Vec<usize>>,
    /// No block below this one is free.
    search: usize,
    /// How often files are open, and those that go when they no longer are.
    users: HashMap<usize, u32>,
    doomed: BTreeSet<usize>,
}

#[rustfmt::skip]
xe_state::state!(Package {
    start, copies, second_root, root, blocks, free, entries, table, hashes, changed, chains, search, users, doomed,
});

fn le(b: &[u8]) -> usize {
    b.iter().rev().fold(0, |v, &b| v << 8 | b as usize)
}

impl Entry {
    pub fn made(&self) -> u64 {
        date(self.dates[0])
    }

    pub fn written(&self) -> u64 {
        date(self.dates[1])
    }
}

impl Package {
    /// `descriptor` is the part of the header that tells how it is laid out.
    pub fn open(descriptor: &[u8; DESCRIPTOR], start: u64, storage: &mut dyn Storage) -> Res<Self> {
        let flags = descriptor[2];
        let number = |at: usize| u32::from_be_bytes(*descriptor[at..].first_chunk().unwrap());
        let mut p = Package {
            start,
            copies: if flags & READ_ONLY != 0 { 1 } else { 2 },
            second_root: flags & SECOND_ROOT != 0,
            root: *descriptor[8..].first_chunk().unwrap(),
            blocks: number(0x1C),
            free: number(0x20),
            entries: Vec::new(),
            table: Vec::new(),
            hashes: HashMap::new(),
            changed: BTreeMap::new(),
            chains: HashMap::new(),
            search: 0,
            users: HashMap::new(),
            doomed: BTreeSet::new(),
        };
        let mut block = le(&descriptor[5..8]);
        for _ in 0..le(&descriptor[3..5]) {
            let data = p.block(block, storage)?;
            p.entries.extend(data.as_chunks::<ENTRY>().0.iter().map(entry));
            p.table.push(block);
            block = p.next(block, storage)?;
        }
        Ok(p)
    }

    /// How it is laid out now, for its header.
    pub fn descriptor(&self) -> [u8; DESCRIPTOR] {
        let mut d = [0; DESCRIPTOR];
        d[0] = DESCRIPTOR as u8;
        d[2] = if self.copies == 1 { READ_ONLY } else { 0 } | if self.second_root { SECOND_ROOT } else { 0 };
        d[3..5].copy_from_slice(&(self.table.len() as u16).to_le_bytes());
        d[5..8].copy_from_slice(&self.table.first().unwrap_or(&0).to_le_bytes()[..3]);
        d[8..0x1C].copy_from_slice(&self.root);
        d[0x1C..0x20].copy_from_slice(&self.blocks.to_be_bytes());
        d[0x20..].copy_from_slice(&self.free.to_be_bytes());
        d
    }

    pub fn can_change(&self) -> bool {
        self.copies == 2
    }

    fn place(&self, block: usize) -> u64 {
        self.start + (block * BLOCK) as u64
    }

    /// Which of all blocks is number `n` of those with data.
    fn data(&self, n: usize) -> usize {
        let above = [(n >= GROUP) as usize * (n / GROUPS + 1), (n >= GROUPS) as usize];
        n + (n / GROUP + 1 + above[0] + above[1]) * self.copies
    }

    /// The first copy of the block with the hash of block `n`, or of the block
    /// of hashes above it on a level.
    fn hashes_of(&self, n: usize, level: u32) -> usize {
        let first = GROUP * (GROUP + self.copies) + self.copies;
        match level {
            0 => self.data(n / GROUP * GROUP) - self.copies,
            1 if n < GROUPS => GROUP + self.copies,
            1 => n / GROUPS * first + self.copies,
            _ => first,
        }
    }

    /// The level whose only block has the hashes that all others hang on.
    fn top(&self) -> u32 {
        (0..2).find(|&level| self.blocks as usize <= GROUP.pow(level + 1)).unwrap_or(2)
    }

    /// The block of hashes for block `n` on a level.
    fn hashes(&mut self, n: usize, level: u32, storage: &mut dyn Storage) -> Res<&mut Hashes> {
        if n >= self.blocks as usize || level > 2 {
            return Err(status::DISK_CORRUPT);
        }
        let key = (level, n / GROUP.pow(level + 1));
        if !self.hashes.contains_key(&key) {
            let second = if self.copies == 1 {
                false
            } else if level == self.top() {
                self.second_root
            } else {
                let above = self.hashes(n, level + 1, storage)?;
                above.data[n / GROUP.pow(level + 1) % GROUP * HASH + STATUS] & SECOND_COPY != 0
            };
            let data = whole(storage, self.place(self.hashes_of(n, level) + second as usize))?;
            self.hashes.insert(key, Hashes { data, second, changed: false });
        }
        Ok(self.hashes.get_mut(&key).unwrap())
    }

    /// The hash, status and next block of block `n`.
    fn about(&mut self, n: usize, storage: &mut dyn Storage) -> Res<&mut [u8]> {
        let hashes = self.hashes(n, 0, storage)?;
        Ok(&mut hashes.data[n % GROUP * HASH..][..HASH])
    }

    fn next(&mut self, n: usize, storage: &mut dyn Storage) -> Res<usize> {
        let about = self.about(n, storage)?;
        Ok(about[STATUS + 1..].iter().fold(0, |v, &b| v << 8 | b as usize))
    }

    /// Set the status of a block and the one after it.
    fn put(&mut self, n: usize, status: u8, next: usize, storage: &mut dyn Storage) -> Res<()> {
        let about = self.about(n, storage)?;
        about[STATUS..].copy_from_slice(&(next as u32 & 0xFF_FFFF | (status as u32) << 24).to_be_bytes());
        self.hashes(n, 0, storage)?.changed = true;
        Ok(())
    }

    fn block(&mut self, n: usize, storage: &mut dyn Storage) -> Res<Vec<u8>> {
        match self.changed.get(&n) {
            Some(data) => Ok(data.clone()),
            None => whole(storage, self.place(self.data(n))),
        }
    }

    /// The number of what is at a path. `Some(None)` is the outermost folder.
    pub fn find(&self, path: &str) -> Option<Option<usize>> {
        path.split('\\').filter(|n| !n.is_empty()).try_fold(None, |folder, name| self.look(folder, name).map(Some))
    }

    fn look(&self, folder: Option<usize>, name: &str) -> Option<usize> {
        self.entries.iter().position(|e| !e.name.is_empty() && e.parent == folder && e.name.eq_ignore_ascii_case(name))
    }

    pub fn list(&self, folder: Option<usize>) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(move |e| e.parent == folder && !e.name.is_empty())
    }

    pub fn entry(&self, file: usize) -> Res<&Entry> {
        self.entries.get(file).filter(|e| !e.name.is_empty()).ok_or(status::INVALID_HANDLE)
    }

    /// Count one that uses a file.
    pub fn enter(&mut self, file: usize) -> Res<()> {
        if self.doomed.contains(&file) {
            return Err(status::DELETE_PENDING);
        }
        *self.users.entry(file).or_default() += 1;
        Ok(())
    }

    /// One user less. With the last one goes a file that is to be deleted.
    pub fn leave(&mut self, file: usize, storage: &mut dyn Storage) -> Res<()> {
        let Some(users) = self.users.get_mut(&file) else { return Ok(()) };
        *users -= 1;
        if *users > 0 {
            return Ok(());
        }
        self.users.remove(&file);
        if self.doomed.remove(&file) {
            self.resize(file, 0, storage)?;
            self.entries[file] = Entry::default();
            self.save(file, storage)?;
        }
        self.chains.remove(&file);
        Ok(())
    }

    /// Have a file go away when everybody has closed it, or stay after all.
    pub fn doom(&mut self, file: usize, doomed: bool) -> Res<()> {
        self.entry(file)?;
        if !doomed {
            self.doomed.remove(&file);
        } else if self.list(Some(file)).next().is_some() {
            return Err(status::DIRECTORY_NOT_EMPTY);
        } else {
            self.doomed.insert(file);
        }
        Ok(())
    }

    /// Make a file or folder.
    pub fn create(&mut self, path: &str, folder: bool, now: u64, storage: &mut dyn Storage) -> Res<usize> {
        let (parent, name) = self.parent(path)?;
        let entry = Entry { name, folder, dates: [fat_date(now); 2], parent, ..Entry::default() };
        let free = self.entries.iter().position(|e| e.name.is_empty());
        let file = match free {
            Some(file) => file,
            None => {
                let block = self.allocate(self.table.last().copied(), storage)?;
                self.changed.insert(block, vec![0; BLOCK]);
                self.table.push(block);
                self.entries.resize(self.entries.len() + ENTRIES, Entry::default());
                self.entries.len() - ENTRIES
            }
        };
        self.entries[file] = entry;
        self.save(file, storage)?;
        Ok(file)
    }

    /// Give a file another path, where nothing is yet.
    pub fn rename(&mut self, file: usize, path: &str, storage: &mut dyn Storage) -> Res<()> {
        let (parent, name) = self.parent(path)?;
        if self.look(parent, &name).is_some_and(|other| other != file) {
            return Err(status::OBJECT_NAME_COLLISION);
        }
        // A folder cannot be inside itself.
        let above = std::iter::successors(parent, |&p| self.entries[p].parent).take(self.entries.len());
        if above.into_iter().any(|p| p == file) {
            return Err(status::ACCESS_DENIED);
        }
        self.entry(file)?;
        (self.entries[file].parent, self.entries[file].name) = (parent, name);
        self.save(file, storage)
    }

    /// Change when a file was made and written. None leaves that as it is.
    pub fn set_dates(&mut self, file: usize, dates: [Option<u64>; 2], storage: &mut dyn Storage) -> Res<()> {
        self.entry(file)?;
        for (old, new) in self.entries[file].dates.iter_mut().zip(dates) {
            *old = new.map_or(*old, fat_date);
        }
        self.save(file, storage)
    }

    /// The folder that a path ends in, and the name there.
    fn parent(&self, path: &str) -> Res<(Option<usize>, String)> {
        let path = path.trim_end_matches('\\');
        let (folder, name) = path.rsplit_once('\\').unwrap_or(("", path));
        let folder = self.find(folder).ok_or(status::OBJECT_PATH_NOT_FOUND)?;
        if folder.is_some_and(|f| !self.entries[f].folder) {
            return Err(status::OBJECT_PATH_NOT_FOUND);
        }
        let good = (1..=LONGEST).contains(&name.len()) && name.bytes().all(|b| (0x20..0x7F).contains(&b));
        if good { Ok((folder, name.to_owned())) } else { Err(status::OBJECT_NAME_INVALID) }
    }

    /// Write what the package says about a file.
    fn save(&mut self, file: usize, storage: &mut dyn Storage) -> Res<()> {
        let block = self.table[file / ENTRIES];
        let count = (self.entries[file].size as usize).div_ceil(BLOCK);
        let mut data = self.block(block, storage)?;
        data[file % ENTRIES * ENTRY..][..ENTRY].copy_from_slice(&bytes(&self.entries[file], count));
        self.change(block, data, storage)
    }

    fn change(&mut self, block: usize, data: Vec<u8>, storage: &mut dyn Storage) -> Res<()> {
        self.changed.insert(block, data);
        if self.changed.len() > KEPT { self.write_blocks(storage) } else { Ok(()) }
    }

    /// Take a free block and put it behind another.
    fn allocate(&mut self, after: Option<usize>, storage: &mut dyn Storage) -> Res<usize> {
        let mut found = None;
        if self.free > 0 {
            for n in self.search..self.blocks as usize {
                if self.about(n, storage)?[STATUS] & USED == 0 {
                    found = Some(n);
                    break;
                }
            }
        }
        let n = match found {
            Some(n) => {
                self.free -= 1;
                n
            }
            None => self.grow(storage)?,
        };
        self.search = n + 1;
        self.put(n, USED, LAST, storage)?;
        if let Some(after) = after {
            self.put(after, USED, n, storage)?;
        }
        Ok(n)
    }

    /// Add a block, with the blocks of hashes that it needs.
    fn grow(&mut self, storage: &mut dyn Storage) -> Res<usize> {
        let (n, top) = (self.blocks as usize, self.top());
        if n >= GROUPS * GROUP {
            return Err(status::DISK_FULL);
        }
        if n > 0 {
            // It may no longer be the one on top, which knows its copy.
            self.hashes(0, top, storage)?;
        }
        self.blocks += 1;
        let blank = || Hashes { data: vec![0; BLOCK], second: false, changed: true };
        if n.is_multiple_of(GROUP) {
            self.hashes.insert((0, n / GROUP), blank());
        }
        if n.is_multiple_of(GROUPS) && n > 0 {
            self.hashes.insert((1, n / GROUPS), blank());
        }
        if self.top() > top {
            self.hashes.insert((self.top(), 0), blank());
            self.hashes.get_mut(&(top, 0)).unwrap().changed = true;
        }
        Ok(n)
    }

    /// The blocks of a file, in order.
    fn chain(&mut self, file: usize, storage: &mut dyn Storage) -> Res<Vec<usize>> {
        if let Some(chain) = self.chains.get(&file) {
            return Ok(chain.clone());
        }
        let &Entry { start, in_a_row, size, .. } = self.entry(file)?;
        let mut chain = Vec::new();
        let mut n = start;
        for _ in 0..(size as usize).div_ceil(BLOCK) {
            if n >= self.blocks as usize {
                return Err(status::DISK_CORRUPT);
            }
            chain.push(n);
            n = if in_a_row { n + 1 } else { self.next(n, storage)? };
        }
        self.chains.insert(file, chain.clone());
        Ok(chain)
    }

    /// Part of a file, which must not go beyond its end.
    pub fn read(&mut self, file: usize, from: u64, bytes: usize, storage: &mut dyn Storage) -> Res<Vec<u8>> {
        let entry = self.entry(file)?;
        if entry.folder || from + bytes as u64 > entry.size as u64 {
            return Err(status::INVALID_DEVICE_REQUEST);
        }
        let chain = self.chain(file, storage)?;
        let mut out = Vec::with_capacity(bytes);
        while out.len() < bytes {
            let at = from as usize + out.len();
            let (n, within) = (chain[at / BLOCK], at % BLOCK);
            let part = (BLOCK - within).min(bytes - out.len());
            match self.changed.get(&n) {
                Some(data) => out.extend(&data[within..within + part]),
                None => {
                    let data = storage.read(self.place(self.data(n)) + within as u64, part)?;
                    if data.len() != part {
                        return Err(status::DISK_CORRUPT);
                    }
                    out.extend(data);
                }
            }
        }
        Ok(out)
    }

    /// Write to a file, which grows if needed.
    pub fn write(&mut self, file: usize, from: u64, data: &[u8], now: u64, storage: &mut dyn Storage) -> Res<()> {
        let end = from + data.len() as u64;
        if end > self.entry(file)?.size as u64 {
            self.resize(file, end, storage)?;
        }
        let chain = self.chain(file, storage)?;
        let mut done = 0;
        while done < data.len() {
            let at = from as usize + done;
            let (n, within) = (chain[at / BLOCK], at % BLOCK);
            let part = (BLOCK - within).min(data.len() - done);
            let mut block = if part == BLOCK { vec![0; BLOCK] } else { self.block(n, storage)? };
            block[within..within + part].copy_from_slice(&data[done..done + part]);
            self.change(n, block, storage)?;
            done += part;
        }
        self.entries[file].dates[1] = fat_date(now);
        self.save(file, storage)
    }

    pub fn resize(&mut self, file: usize, size: u64, storage: &mut dyn Storage) -> Res<()> {
        let bytes = u32::try_from(size).map_err(|_| status::DISK_FULL)?;
        if self.entry(file)?.folder {
            return if size == 0 { Ok(()) } else { Err(status::INVALID_DEVICE_REQUEST) };
        }
        let mut chain = self.chain(file, storage)?;
        if self.entries[file].in_a_row {
            // From here on the hashes tell the order.
            for pair in chain.windows(2) {
                self.put(pair[0], USED, pair[1], storage)?;
            }
            self.entries[file].in_a_row = false;
        }
        let count = size.div_ceil(BLOCK as u64) as usize;
        while chain.len() < count {
            let n = self.allocate(chain.last().copied(), storage)?;
            self.changed.insert(n, vec![0; BLOCK]);
            chain.push(n);
        }
        for n in chain.split_off(count) {
            self.put(n, 0, 0, storage)?;
            self.changed.remove(&n);
            self.free += 1;
            self.search = self.search.min(n);
        }
        if let Some(&last) = chain.last() {
            self.put(last, USED, LAST, storage)?;
        }
        self.entries[file].size = bytes;
        self.entries[file].start = chain.first().copied().unwrap_or(0);
        self.chains.insert(file, chain);
        self.save(file, storage)
    }

    fn write_blocks(&mut self, storage: &mut dyn Storage) -> Res<()> {
        while let Some((n, data)) = self.changed.pop_first() {
            storage.write(self.place(self.data(n)), &data)?;
            self.about(n, storage)?[..STATUS].copy_from_slice(&sha1(&[&data]));
            self.hashes(n, 0, storage)?.changed = true;
        }
        Ok(())
    }

    /// Bring all changes to the file. Hashes go to the copies that are not in
    /// use, so the header that is there still leads to what was.
    pub fn flush(&mut self, storage: &mut dyn Storage) -> Res<()> {
        self.write_blocks(storage)?;
        let top = self.top();
        for level in 0..=top {
            let mut numbers: Vec<usize> = self.hashes.iter().filter(|(k, h)| k.0 == level && h.changed).map(|(k, _)| k.1).collect();
            numbers.sort_unstable();
            for number in numbers {
                let n = number * GROUP.pow(level + 1);
                let place = self.hashes_of(n, level);
                let hashes = self.hashes.get_mut(&(level, number)).unwrap();
                hashes.second = !hashes.second;
                hashes.changed = false;
                let (second, hash) = (hashes.second, sha1(&[&hashes.data]));
                // How many blocks below are free (from the Xenia project).
                let free = |entry: &[u8; HASH]| match level {
                    0 => (entry[STATUS] & USED == 0) as u32,
                    _ => u32::from_be_bytes(*entry[STATUS..].first_chunk().unwrap()) & 0x7FFF,
                };
                let known = (self.blocks as usize - n).div_ceil(GROUP.pow(level)).min(GROUP);
                let free: u32 = hashes.data.as_chunks::<HASH>().0[..known].iter().map(free).sum();
                storage.write(self.start + ((place + second as usize) * BLOCK) as u64, &hashes.data)?;
                if level == top {
                    (self.root, self.second_root) = (hash, second);
                    continue;
                }
                let slot = number % GROUP * HASH;
                let above = self.hashes(n, level + 1, storage)?;
                above.data[slot..slot + STATUS].copy_from_slice(&hash);
                above.data[slot + STATUS..slot + HASH].copy_from_slice(&(free | (second as u32) << 30).to_be_bytes());
                above.changed = true;
            }
        }
        Ok(())
    }
}

fn whole(storage: &mut dyn Storage, at: u64) -> Res<Vec<u8>> {
    storage.read(at, BLOCK).and_then(|b| if b.len() == BLOCK { Ok(b) } else { Err(status::DISK_CORRUPT) })
}

fn entry(e: &[u8; ENTRY]) -> Entry {
    let length = (e[0x28] & 0x3F).min(LONGEST as u8) as usize;
    let parent = u16::from_be_bytes([e[0x32], e[0x33]]);
    let number = |at: usize| u32::from_be_bytes(*e[at..].first_chunk().unwrap());
    Entry {
        name: e[..length].iter().map(|&b| b as char).collect(),
        folder: e[0x28] & 0x80 != 0,
        in_a_row: e[0x28] & 0x40 != 0,
        size: number(0x34),
        dates: [number(0x38), number(0x3C)],
        parent: (parent != OUTERMOST).then_some(parent as usize),
        start: le(&e[0x2F..0x32]),
    }
}

/// The reverse, for a file with this many blocks.
fn bytes(entry: &Entry, count: usize) -> [u8; ENTRY] {
    let mut e = [0; ENTRY];
    if entry.name.is_empty() {
        return e;
    }
    let name = name_bytes(&entry.name);
    e[..name.len()].copy_from_slice(&name);
    e[0x28] = name.len() as u8 | (entry.folder as u8) << 7 | (entry.in_a_row as u8) << 6;
    e[0x29..0x2C].copy_from_slice(&count.to_le_bytes()[..3]);
    e[0x2C..0x2F].copy_from_slice(&count.to_le_bytes()[..3]);
    e[0x2F..0x32].copy_from_slice(&entry.start.to_le_bytes()[..3]);
    e[0x32..0x34].copy_from_slice(&entry.parent.map_or(OUTERMOST, |p| p as u16).to_be_bytes());
    e[0x34..0x38].copy_from_slice(&entry.size.to_be_bytes());
    e[0x38..].copy_from_slice(entry.dates.map(u32::to_be_bytes).as_flattened());
    e
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 0xA000;
    const NOW: u64 = 133_000_000_000_000_000;

    #[derive(Default)]
    struct File(Vec<u8>);

    impl Storage for File {
        fn read(&mut self, at: u64, bytes: usize) -> Res<Vec<u8>> {
            let end = (at as usize + bytes).min(self.0.len());
            Ok(self.0.get(at as usize..end).unwrap_or_default().to_vec())
        }
        fn write(&mut self, at: u64, data: &[u8]) -> Res<()> {
            let end = at as usize + data.len();
            self.0.resize(self.0.len().max(end), 0);
            self.0[at as usize..end].copy_from_slice(data);
            Ok(())
        }
    }

    #[test]
    fn a_name_of_other_letters_stays_as_it_is() {
        let mut e = [0; ENTRY];
        e[..LONGEST].fill(0xE9);
        e[0x28] = LONGEST as u8;
        assert_eq!(bytes(&entry(&e), 0)[..0x29], e[..0x29]);
    }

    fn empty() -> Package {
        let mut d = [0; DESCRIPTOR];
        d[0] = DESCRIPTOR as u8;
        Package::open(&d, START, &mut File::default()).unwrap()
    }

    fn pattern(bytes: usize, seed: usize) -> Vec<u8> {
        (0..bytes).map(|i| ((i * 31 + seed) >> 3) as u8).collect()
    }

    /// Follow the hashes from the root down to every block.
    fn check(p: &mut Package, file: &mut File) {
        let top = p.top();
        for level in 0..=top {
            for n in (0..p.blocks as usize).step_by(GROUP.pow(level + 1)) {
                let hash = sha1(&[&p.hashes(n, level, file).unwrap().data]);
                let expected = if level == top {
                    p.root
                } else {
                    let slot = n / GROUP.pow(level + 1) % GROUP * HASH;
                    *p.hashes(n, level + 1, file).unwrap().data[slot..].first_chunk().unwrap()
                };
                assert_eq!(hash, expected, "level {level}, block {n}");
            }
        }
        for n in 0..p.blocks as usize {
            let about = p.about(n, file).unwrap().to_vec();
            if about[STATUS] & USED != 0 {
                assert_eq!(sha1(&[&p.block(n, file).unwrap()]), about[..STATUS], "block {n}");
            }
        }
    }

    /// Where blocks are in packages of both kinds, as the Free60 wiki has it.
    #[test]
    fn hashes_are_between_the_data() {
        let two = empty();
        let one = Package { copies: 1, ..empty() };
        assert_eq!([0, 169, 170, 28_899, 28_900].map(|n| one.data(n)), [1, 170, 173, 29_070, 29_074]);
        assert_eq!([0, 170, 28_900].map(|n| one.hashes_of(n, 0)), [0, 172, 29_073]);
        assert_eq!([0, 28_900].map(|n| one.hashes_of(n, 1)), [171, 29_072]);
        assert_eq!(one.hashes_of(0, 2), 29_071);
        assert_eq!([0, 170].map(|n| two.data(n)), [2, 176]);
        assert_eq!([two.hashes_of(170, 0), two.hashes_of(0, 1), two.hashes_of(0, 2)], [174, 172, 0x723A]);
    }

    #[test]
    fn files_come_back_the_same_from_a_package_of_any_size() {
        // One, two and three levels of hashes.
        for blocks in [3, 400, 29_100] {
            let (mut p, mut file) = (empty(), File::default());
            let folder = p.create("Folder", true, NOW, &mut file).unwrap();
            let small = p.create("Folder\\small", false, NOW, &mut file).unwrap();
            p.write(small, 0, b"some text", NOW, &mut file).unwrap();
            p.flush(&mut file).unwrap();
            let large = p.create("large", false, NOW, &mut file).unwrap();
            let data = pattern(blocks * BLOCK - 5, blocks);
            for (i, part) in data.chunks(1_000_001).enumerate() {
                p.write(large, i as u64 * 1_000_001, part, NOW, &mut file).unwrap();
            }
            p.flush(&mut file).unwrap();

            let mut p = Package::open(&p.descriptor(), START, &mut file).unwrap();
            assert_eq!(p.find("folder").unwrap(), Some(folder));
            let small = p.find("\\FOLDER\\Small").unwrap().unwrap();
            assert_eq!(p.read(small, 5, 4, &mut file).unwrap(), b"text");
            let large = p.find("large").unwrap().unwrap();
            assert!(p.read(large, 0, data.len(), &mut file).unwrap() == data, "{blocks} blocks");
            check(&mut p, &mut file);
        }
    }

    #[test]
    fn the_old_header_leads_to_the_old_files() {
        let (mut p, mut file) = (empty(), File::default());
        let one = p.create("one", false, NOW, &mut file).unwrap();
        p.write(one, 0, &pattern(9000, 1), NOW, &mut file).unwrap();
        p.flush(&mut file).unwrap();
        let old = p.descriptor();
        let two = p.create("two", false, NOW, &mut file).unwrap();
        p.write(two, 0, &pattern(9000, 2), NOW, &mut file).unwrap();
        p.flush(&mut file).unwrap();
        assert_ne!(p.descriptor(), old);
        let mut before = Package::open(&old, START, &mut file).unwrap();
        assert_eq!(before.read(one, 0, 9000, &mut file).unwrap(), pattern(9000, 1));
    }

    #[test]
    fn blocks_of_deleted_files_are_used_again() {
        let (mut p, mut file) = (empty(), File::default());
        let one = p.create("one", false, NOW, &mut file).unwrap();
        p.write(one, 0, &pattern(50_000, 1), NOW, &mut file).unwrap();
        let blocks = p.blocks;
        p.enter(one).unwrap();
        p.doom(one, true).unwrap();
        assert!(p.find("one").is_some());
        p.leave(one, &mut file).unwrap();
        assert!(p.find("one").is_none());
        assert_eq!(p.free, blocks - 1);
        let two = p.create("two", false, NOW, &mut file).unwrap();
        p.write(two, 0, &pattern(50_000, 2), NOW, &mut file).unwrap();
        p.flush(&mut file).unwrap();
        assert_eq!((p.blocks, p.free), (blocks, 0));
        check(&mut p, &mut file);
    }

    #[test]
    fn a_file_can_get_another_size_and_folder() {
        let (mut p, mut file) = (empty(), File::default());
        let f = p.create("f", true, NOW, &mut file).unwrap();
        let one = p.create("one", false, NOW, &mut file).unwrap();
        p.write(one, 0, &pattern(9000, 1), NOW, &mut file).unwrap();
        p.resize(one, 5000, &mut file).unwrap();
        p.rename(one, "f\\two", &mut file).unwrap();
        assert_eq!(p.rename(f, "f\\two\\f", &mut file), Err(status::OBJECT_PATH_NOT_FOUND));
        assert_eq!(p.rename(f, "f\\f", &mut file), Err(status::ACCESS_DENIED));
        assert_eq!(p.doom(f, true), Err(status::DIRECTORY_NOT_EMPTY));
        p.flush(&mut file).unwrap();
        let mut p = Package::open(&p.descriptor(), START, &mut file).unwrap();
        let two = p.find("f\\two").unwrap().unwrap();
        assert_eq!(p.entry(two).unwrap().size, 5000);
        assert_eq!(p.read(two, 0, 5000, &mut file).unwrap(), pattern(9000, 1)[..5000]);
        assert_eq!(p.free, 1);
    }

    #[test]
    fn a_damaged_package_is_an_error() {
        let (mut p, mut file) = (empty(), File::default());
        let one = p.create("one", false, NOW, &mut file).unwrap();
        p.write(one, 0, &pattern(9000, 1), NOW, &mut file).unwrap();
        p.flush(&mut file).unwrap();
        for i in 0..DESCRIPTOR {
            let mut d = p.descriptor();
            d[i] ^= 0xFF;
            if let Ok(mut p) = Package::open(&d, START, &mut file) {
                let _ = p.read(one, 0, 9000, &mut file);
            }
        }
        file.0.truncate(0xC000);
        assert!(Package::open(&p.descriptor(), START, &mut file).is_err());
    }
}
