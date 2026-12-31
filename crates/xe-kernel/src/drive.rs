//! The files in a volume of one of the user's drives, such as the one where the
//! console keeps games, saves and profiles. [`crate::layout`] knows how they
//! are kept.
//!
//! Everything is written at once, and in an order that leaves the files that
//! were there whole if it ends after any write: a table's entry for a cluster
//! comes before what leads to that cluster, and goes after it. What can be
//! left are clusters that nothing uses, or two names for a file that was being
//! moved.

use std::collections::{BTreeMap, BTreeSet};

use crate::files::{About, Entry, attribute};
use crate::kernel::status;
use crate::layout::{FREE, GONE, Item, LAST, Place};
use crate::storage::{Res, Storage, date, fat_date};

/// Entries of the table that are written together.
const TOGETHER: usize = 1024;
/// Attributes that programs can choose.
const KEPT: u32 = 0x27;

/// An open file or directory.
#[derive(Default)]
struct Node {
    /// Its first cluster is only right in `clusters`.
    item: Item,
    clusters: Vec<u32>,
    users: u32,
    /// It goes when nobody uses it any more.
    doomed: bool,
}

xe_state::state!(Node { item, clusters, users, doomed });

#[derive(Default)]
pub struct Drive {
    place: Place,
    /// Parts of the table that are not written yet.
    changed: BTreeSet<usize>,
    free: u64,
    search: usize,
    nodes: BTreeMap<u64, Node>,
    made: u64,
}

// The drive has the place itself; see [`Drive::reopen`].
xe_state::state!(Drive { changed, free, search, nodes, made } skip { place });

impl Node {
    /// As its entry has to be.
    fn item(&self) -> Item {
        Item { first: self.clusters.first().copied().unwrap_or(FREE), ..self.item.clone() }
    }
}

fn about(item: &Item, unit: usize) -> About {
    let attributes = if item.attributes == 0 { attribute::NORMAL } else { item.attributes as u32 };
    let size = if item.is_folder() { 0 } else { item.size as u64 };
    About { size, attributes, made: date(item.dates[0]), date: date(item.dates[1]), unit: unit as u64 }
}

impl Drive {
    /// The volume in a place of this size. None if there is none. Its files get
    /// numbers after `made`, so that none is taken for one of another volume.
    pub fn open(disk: &mut dyn Storage, size: u64, made: u64) -> Option<Drive> {
        let place = Place::open(disk, size)?;
        let free = place.fat[place.lowest as usize..].iter().filter(|&&n| n == FREE).count() as u64;
        Some(Drive { place, changed: BTreeSet::new(), free, search: 2, nodes: BTreeMap::new(), made })
    }

    /// Have all of the table be on the drive, so that a saved state can do
    /// without it.
    pub fn settle(&mut self, disk: &mut dyn Storage) -> Res<()> {
        self.write_table(disk)
    }

    /// Go on after a state was loaded, with the drive as it was then. False if
    /// there is no volume in this part of it.
    pub fn reopen(&mut self, disk: &mut dyn Storage, size: u64) -> bool {
        Place::open(disk, size).map(|place| self.place = place).is_some()
    }

    /// Whether something on it is open.
    pub fn in_use(&self) -> bool {
        !self.nodes.is_empty()
    }

    /// Whether it is laid out in the console's own way.
    pub fn is_fatx(&self) -> bool {
        self.place.kind.is_fatx()
    }

    /// Clusters in all, and those that are free.
    pub fn room(&self) -> [u64; 2] {
        [self.place.fat.len() as u64 - self.place.lowest as u64, self.free]
    }

    pub fn cluster(&self) -> usize {
        self.place.cluster
    }

    fn put(&mut self, cluster: u32, next: u32) {
        self.place.fat[cluster as usize] = next;
        self.changed.insert(cluster as usize / TOGETHER);
    }

    /// Free clusters, one after the other. They are only in the table on the
    /// drive once it is written, and [`Drive::join`] has a file lead to them.
    fn take(&mut self, count: usize) -> Res<Vec<u32>> {
        if count as u64 > self.free {
            return Err(status::DISK_FULL);
        }
        let mut new: Vec<u32> = Vec::with_capacity(count);
        for _ in 0..count {
            let fat = &self.place.fat;
            let found = (self.search..fat.len()).chain(2..self.search).find(|&i| fat[i] == FREE).ok_or(status::DISK_FULL)?;
            self.search = found + 1;
            self.free -= 1;
            self.put(found as u32, LAST);
            if let Some(&last) = new.last() {
                self.put(last, found as u32);
            }
            new.push(found as u32);
        }
        Ok(new)
    }

    /// Put new clusters behind those of a file.
    fn join(&mut self, disk: &mut dyn Storage, clusters: &mut Vec<u32>, new: Vec<u32>) -> Res<()> {
        if let (Some(&last), Some(&first)) = (clusters.last(), new.first()) {
            if self.changed.iter().any(|&part| part != last as usize / TOGETHER) {
                self.write_table(disk)?;
            }
            self.put(last, first);
        }
        clusters.extend(new);
        self.write_table(disk)
    }

    /// Give back the clusters of a file after the first `count`.
    fn shorten(&mut self, disk: &mut dyn Storage, clusters: &mut Vec<u32>, count: usize) -> Res<()> {
        let rest = clusters.split_off(count.min(clusters.len()));
        if let Some(&last) = clusters.last().filter(|_| !rest.is_empty()) {
            self.put(last, LAST);
            if rest.iter().any(|c| c / TOGETHER as u32 != last / TOGETHER as u32) {
                self.write_table(disk)?;
            }
        }
        for cluster in rest {
            self.put(cluster, FREE);
            self.free += 1;
            self.search = self.search.min(cluster as usize);
        }
        self.write_table(disk)
    }

    fn write_table(&mut self, disk: &mut dyn Storage) -> Res<()> {
        while let Some(&part) = self.changed.first() {
            let (from, kind) = (part * TOGETHER, self.place.kind);
            let to = (from + TOGETHER).min(self.place.fat.len());
            disk.write(self.place.table + (from * kind.width()) as u64, &kind.links(&self.place.fat[from..to]))?;
            self.changed.remove(&part);
        }
        Ok(())
    }

    /// The clusters of the directory that a path ends in, and the name there.
    fn parent<'a>(&self, disk: &mut dyn Storage, path: &'a str) -> Res<(Vec<u32>, &'a str)> {
        let mut clusters = self.place.chain(self.place.root)?;
        let mut names = path.split('\\').filter(|n| !n.is_empty()).peekable();
        while let Some(name) = names.next() {
            if names.peek().is_none() {
                return Ok((clusters, name));
            }
            let found = self.look(disk, &clusters, name)?.filter(Item::is_folder);
            clusters = self.place.chain(found.ok_or(status::OBJECT_PATH_NOT_FOUND)?.first)?;
        }
        Ok((clusters, ""))
    }

    fn look(&self, disk: &mut dyn Storage, clusters: &[u32], name: &str) -> Res<Option<Item>> {
        Ok(self.place.items(disk, clusters)?.into_iter().find(|i| i.name.eq_ignore_ascii_case(name)))
    }

    fn add_node(&mut self, item: Item, clusters: Vec<u32>) -> u64 {
        self.made += 1;
        self.nodes.insert(self.made, Node { item, clusters, users: 1, doomed: false });
        self.made
    }

    /// One that is not there was open when its drive was unplugged or its
    /// volume dismounted.
    fn node(&self, number: u64) -> Res<&Node> {
        self.nodes.get(&number).ok_or(status::DEVICE_REMOVED)
    }

    fn node_mut(&mut self, number: u64) -> Res<&mut Node> {
        self.nodes.get_mut(&number).ok_or(status::DEVICE_REMOVED)
    }

    /// Open what is at a path. Whoever does has to [`Drive::leave`] it.
    pub fn find(&mut self, disk: &mut dyn Storage, path: &str) -> Res<u64> {
        let (clusters, name) = self.parent(disk, path)?;
        let item = match name {
            "" => Item { attributes: attribute::DIRECTORY as u8, first: self.place.root, ..Item::default() },
            name => self.look(disk, &clusters, name)?.ok_or(status::OBJECT_NAME_NOT_FOUND)?,
        };
        if let Some((&number, node)) = self.nodes.iter_mut().find(|(_, n)| n.item.at == item.at) {
            if node.doomed {
                return Err(status::DELETE_PENDING);
            }
            node.users += 1;
            return Ok(number);
        }
        let clusters = self.place.chain(item.first)?;
        let lacks = item.size as u64 > (clusters.len() * self.place.cluster) as u64;
        if if item.is_folder() { clusters.is_empty() } else { lacks } {
            return Err(status::DISK_CORRUPT);
        }
        Ok(self.add_node(item, clusters))
    }

    /// Where a number of entries can go in a row in a directory. If there is no
    /// such place, those that are free at its end.
    fn vacant(&self, disk: &mut dyn Storage, clusters: &[u32], count: usize) -> Res<Vec<u64>> {
        let (mut free, mut ended, size) = (Vec::new(), false, self.place.kind.entry());
        for &cluster in clusters {
            let bytes = disk.read(self.place.at(cluster), self.place.cluster)?;
            for (at, e) in (self.place.at(cluster)..).step_by(size).zip(bytes.chunks_exact(size)) {
                ended |= self.place.kind.ends(e[0]);
                if !ended && e[0] != GONE {
                    free.clear();
                    continue;
                }
                free.push(at);
                if free.len() == count {
                    return Ok(free);
                }
            }
        }
        Ok(free)
    }

    /// Put a file into a directory. `item` then knows where its entries are.
    fn add_entry(&mut self, disk: &mut dyn Storage, mut clusters: Vec<u32>, name: &str, item: &mut Item) -> Res<()> {
        let others = if self.is_fatx() { Vec::new() } else { self.place.items(disk, &clusters)? };
        let mut entries = self.place.entries(name, &others)?;
        self.place.put(entries.last_mut().unwrap(), item);
        let mut places = self.vacant(disk, &clusters, entries.len())?;
        if places.len() < entries.len() {
            let size = self.place.kind.entry();
            let new = self.take((entries.len() - places.len()).div_ceil(self.place.cluster / size))?;
            for &cluster in &new {
                let at = self.place.at(cluster);
                disk.write(at, &vec![self.place.kind.blank(); self.place.cluster])?;
                places.extend((at..at + self.place.cluster as u64).step_by(size));
            }
            self.join(disk, &mut clusters, new)?;
            if let Some(open) = self.nodes.values_mut().find(|n| n.clusters.first() == clusters.first()) {
                open.clusters = clusters;
            }
        }
        self.write_table(disk)?;
        places.truncate(entries.len());
        for (&at, entry) in places.iter().zip(&entries) {
            disk.write(at, entry)?;
        }
        (item.at, item.name) = (places.pop().unwrap(), name.to_owned());
        item.long = places;
        Ok(())
    }

    /// Take the entries of a file away, the one that counts first.
    fn erase(&self, disk: &mut dyn Storage, item: &Item) -> Res<()> {
        [&item.at].into_iter().chain(&item.long).try_for_each(|&at| disk.write(at, &[GONE]))
    }

    /// Make a file or directory, and open it.
    pub fn create(&mut self, disk: &mut dyn Storage, path: &str, folder: bool, attributes: u32, now: u64) -> Res<u64> {
        let (parent, name) = self.parent(disk, path)?;
        self.place.entries(name, &[])?;
        let attributes = self.place.attributes(folder, (attributes & KEPT) as u8);
        let mut item = Item { attributes, dates: [fat_date(now); 3], ..Item::default() };
        let mut clusters = Vec::new();
        if folder {
            clusters = self.take(1)?;
            item.first = clusters[0];
            disk.write(self.place.at(item.first), &self.place.new_directory(&item, parent[0]))?;
        }
        self.add_entry(disk, parent, name, &mut item)?;
        Ok(self.add_node(item, clusters))
    }

    /// One user less. With the last one goes a file that is to be deleted.
    pub fn leave(&mut self, disk: &mut dyn Storage, number: u64) -> Res<()> {
        let Some(node) = self.nodes.get_mut(&number) else { return Ok(()) };
        node.users -= 1;
        if node.users > 0 {
            return Ok(());
        }
        let mut node = self.nodes.remove(&number).unwrap();
        if node.doomed {
            self.erase(disk, &node.item)?;
            self.shorten(disk, &mut node.clusters, 0)?;
        }
        Ok(())
    }

    /// Have a file go away when everybody has closed it, or stay after all.
    pub fn doom(&mut self, disk: &mut dyn Storage, number: u64, doomed: bool) -> Res<()> {
        let node = self.node(number)?;
        if doomed && node.item.at == 0 || node.item.attributes as u32 & attribute::READ_ONLY != 0 {
            return Err(status::CANNOT_DELETE);
        }
        if doomed && node.item.is_folder() && !self.place.items(disk, &node.clusters)?.is_empty() {
            return Err(status::DIRECTORY_NOT_EMPTY);
        }
        self.node_mut(number)?.doomed = doomed;
        Ok(())
    }

    /// Move a file or directory to another path. A file that is there already
    /// goes if `replace` says so.
    pub fn rename(&mut self, disk: &mut dyn Storage, number: u64, path: &str, replace: bool) -> Res<()> {
        let (parent, name) = self.parent(disk, path)?;
        let node = self.node(number)?;
        if node.item.at == 0 {
            return Err(status::ACCESS_DENIED);
        }
        // A folder cannot be inside itself.
        for (end, _) in path.match_indices('\\').chain([(path.len(), "")]).filter(|_| node.item.is_folder()) {
            if self.parent(disk, &path[..end])?.0.first() == node.clusters.first() {
                return Err(status::ACCESS_DENIED);
            }
        }
        let old = node.item();
        let mut item = old.clone();
        if let Some(other) = self.look(disk, &parent, name)?.filter(|i| i.at != old.at) {
            if !replace {
                return Err(status::OBJECT_NAME_COLLISION);
            }
            let open = self.nodes.values().any(|n| n.item.at == other.at);
            if open || other.is_folder() || other.attributes as u32 & attribute::READ_ONLY != 0 {
                return Err(status::ACCESS_DENIED);
            }
            // One write makes the name lead from the old content to the new.
            let mut clusters = self.place.chain(other.first)?;
            (item.at, item.long, item.name) = (other.at, other.long, other.name);
            self.save(disk, &item)?;
            self.node_mut(number)?.item = item;
            self.erase(disk, &old)?;
            return self.shorten(disk, &mut clusters, 0);
        }
        let size = self.place.cluster as u64;
        if self.is_fatx() && parent.iter().any(|&c| (self.place.at(c)..self.place.at(c) + size).contains(&old.at)) {
            // It stays where it is, so there is never more or less than one.
            let mut entry = self.place.entries(name, &[])?.remove(0);
            self.place.put(&mut entry, &item);
            item.name = name.to_owned();
            self.node_mut(number)?.item = item;
            return disk.write(old.at, &entry);
        }
        let above = parent[0];
        self.add_entry(disk, parent, name, &mut item)?;
        let first = item.first;
        self.node_mut(number)?.item = item;
        self.erase(disk, &old)?;
        if old.is_folder() && !self.is_fatx() {
            // It knows what it is in.
            let (at, size) = (self.place.at(first), 2 * self.place.kind.entry());
            return disk.write(at, &self.place.new_directory(&old, above)[..size]);
        }
        Ok(())
    }

    pub fn about(&self, number: u64) -> Res<About> {
        self.node(number).map(|n| about(&n.item, self.place.cluster))
    }

    pub fn list(&mut self, disk: &mut dyn Storage, number: u64) -> Res<Vec<Entry>> {
        let items = self.place.items(disk, &self.node(number)?.clusters)?;
        Ok(items.into_iter().map(|i| Entry { about: about(&i, self.place.cluster), name: i.name }).collect())
    }

    /// Where parts of a file are on the drive, neighbours together.
    fn pieces(&self, clusters: &[u32], from: u64, bytes: usize) -> Vec<(u64, usize)> {
        let size = self.place.cluster;
        let (mut out, mut from, mut left) = (Vec::<(u64, usize)>::new(), from, bytes);
        while left > 0 {
            let within = from as usize % size;
            let part = (size - within).min(left);
            let at = self.place.at(clusters[from as usize / size]) + within as u64;
            match out.last_mut() {
                Some((start, length)) if *start + *length as u64 == at => *length += part,
                _ => out.push((at, part)),
            }
            from += part as u64;
            left -= part;
        }
        out
    }

    /// Where a whole file is.
    pub fn places(&self, number: u64) -> Res<Vec<(u64, usize)>> {
        self.node(number).map(|n| self.pieces(&n.clusters, 0, n.item.size as usize))
    }

    /// Part of a file, which must not go beyond its end.
    pub fn read(&self, disk: &mut dyn Storage, number: u64, from: u64, bytes: usize) -> Res<Vec<u8>> {
        let node = self.node(number)?;
        if node.item.is_folder() {
            return Err(status::INVALID_DEVICE_REQUEST);
        }
        let mut data = Vec::with_capacity(bytes);
        for (at, length) in self.pieces(&node.clusters, from, bytes) {
            data.extend(disk.read(at, length)?);
        }
        Ok(data)
    }

    /// Write to a file, which grows if needed. What lies between its old end
    /// and `from` is whatever the drive had there.
    pub fn write(&mut self, disk: &mut dyn Storage, number: u64, from: u64, data: &[u8], now: u64) -> Res<()> {
        let end = u32::try_from(from + data.len() as u64).map_err(|_| status::DISK_FULL)?;
        let longer = end > self.node(number)?.item.size;
        if self.node(number)?.item.is_folder() {
            return Err(status::INVALID_DEVICE_REQUEST);
        }
        if longer {
            self.lengthen(disk, number, end)?;
        }
        let mut rest = data;
        for (at, length) in self.pieces(&self.node(number)?.clusters, from, data.len()) {
            let (part, more) = rest.split_at(length);
            disk.write(at, part)?;
            rest = more;
        }
        let node = self.node_mut(number)?;
        let old = std::mem::replace(&mut node.item.dates[1], fat_date(now));
        if longer || old != node.item.dates[1] {
            // The size last, so that it never promises what is not written.
            node.item.size = node.item.size.max(end);
            let item = node.item();
            self.save(disk, &item)?;
        }
        Ok(())
    }

    /// Give a file the clusters it needs to have this size.
    fn lengthen(&mut self, disk: &mut dyn Storage, number: u64, size: u32) -> Res<()> {
        let missing = (size as usize).div_ceil(self.place.cluster).saturating_sub(self.node(number)?.clusters.len());
        let new = self.take(missing)?;
        let mut clusters = std::mem::take(&mut self.node_mut(number)?.clusters);
        let joined = self.join(disk, &mut clusters, new);
        self.node_mut(number)?.clusters = clusters;
        joined
    }

    pub fn resize(&mut self, disk: &mut dyn Storage, number: u64, size: u64) -> Res<()> {
        let size = u32::try_from(size).map_err(|_| status::DISK_FULL)?;
        if self.node(number)?.item.is_folder() {
            return Err(status::INVALID_DEVICE_REQUEST);
        }
        self.lengthen(disk, number, size)?;
        let count = (size as usize).div_ceil(self.place.cluster);
        let node = self.node_mut(number)?;
        node.item.size = size;
        let mut all = node.clusters.clone();
        node.clusters.truncate(count);
        let item = node.item();
        // The entry first, so that it never leads to what is given back.
        self.save(disk, &item)?;
        self.shorten(disk, &mut all, count)
    }

    /// Change what a file is like. None leaves something as it is.
    pub fn change(&mut self, disk: &mut dyn Storage, number: u64, attributes: Option<u32>, dates: [Option<u64>; 3]) -> Res<()> {
        let node = self.node_mut(number)?;
        if let Some(attributes) = attributes {
            node.item.attributes = node.item.attributes & !(KEPT as u8) | (attributes & KEPT) as u8;
        }
        for (old, new) in node.item.dates.iter_mut().zip(dates) {
            *old = new.map_or(*old, fat_date);
        }
        let item = node.item();
        self.save(disk, &item)
    }

    /// Write what the entry of a file says about it.
    fn save(&self, disk: &mut dyn Storage, item: &Item) -> Res<()> {
        if item.at == 0 {
            return Ok(());
        }
        let mut entry = disk.read(item.at, self.place.kind.entry())?;
        self.place.put(&mut entry, item);
        disk.write(item.at, &entry)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::layout::Kind;
    use crate::storage::Row;
    use xe_machine::disk_image::DiskImage;
    use xe_machine::fatx::{self, Volume};

    const NOW: u64 = 133_000_000_000_000_000;

    pub struct Folder(pub std::path::PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl Folder {
        pub fn new(test: &str) -> Folder {
            let folder = Folder(std::env::temp_dir().join(format!("xe-kernel-{test}-{}", std::process::id())));
            std::fs::create_dir_all(&folder.0).unwrap();
            folder
        }
    }

    /// A formatted hard drive that is gone after the test.
    fn hard_drive(test: &str) -> (Folder, DiskImage) {
        let folder = Folder::new(test);
        let path = folder.0.join("drive.img");
        DiskImage::create(&path, 8_000_000_000 / 512).unwrap();
        let mut disk = DiskImage::open(&path, false).unwrap();
        fatx::format(&mut disk).unwrap();
        (folder, disk)
    }

    const CLUSTER: usize = 0x1000;
    const KINDS: [Kind; 3] = [Kind::Narrow, Kind::Wide, Kind::Fat32];

    /// A volume in memory that stops to take anything after some writes.
    #[derive(Clone)]
    struct Sheet {
        size: u64,
        sectors: BTreeMap<u64, [u8; 512]>,
        writes: usize,
    }

    impl Storage for Sheet {
        fn read(&mut self, at: u64, bytes: usize) -> Res<Vec<u8>> {
            let mut data = vec![0; bytes];
            for (sector, content) in self.sectors.range(at / 512..(at + bytes as u64).div_ceil(512)) {
                for (i, b) in content.iter().enumerate() {
                    if let Some(to) = (sector * 512 + i as u64).checked_sub(at).and_then(|i| data.get_mut(i as usize)) {
                        *to = *b;
                    }
                }
            }
            Ok(data)
        }

        fn write(&mut self, at: u64, data: &[u8]) -> Res<()> {
            self.writes = self.writes.checked_sub(1).ok_or(status::DEVICE_REMOVED)?;
            for (at, b) in (at..).zip(data) {
                self.sectors.entry(at / 512).or_insert([0; 512])[at as usize % 512] = *b;
            }
            Ok(())
        }
    }

    impl Sheet {
        /// A volume with nothing in it.
        fn new(kind: Kind) -> Sheet {
            let size = if kind == Kind::Narrow { 0x400_0000 } else { 0x1200_0000 };
            let mut sheet = Sheet { size, sectors: BTreeMap::new(), writes: usize::MAX };
            let mut start = [0; 512];
            if kind == Kind::Fat32 {
                let sectors = (size / 512) as u32;
                let table = 0x400u32;
                start[82..87].copy_from_slice(b"FAT32");
                start[510..].copy_from_slice(&[0x55, 0xAA]);
                start[11..17].copy_from_slice(&[0, 2, (CLUSTER / 512) as u8, 32, 0, 2]);
                start[32..36].copy_from_slice(&sectors.to_le_bytes());
                start[36..40].copy_from_slice(&table.to_le_bytes());
                start[44..48].copy_from_slice(&2u32.to_le_bytes());
            } else {
                start[..16].copy_from_slice(&[*b"XTAF", [1; 4], ((CLUSTER / 512) as u32).to_be_bytes(), 1u32.to_be_bytes()].concat());
            }
            sheet.write(0, &start).unwrap();
            let place = Place::open(&mut sheet, size).unwrap();
            assert_eq!(place.kind, kind);
            sheet.write(place.table, &kind.links(&[LAST; 3][..place.root as usize + 1])).unwrap();
            sheet.write(place.at(place.root), &[kind.blank(); CLUSTER]).unwrap();
            sheet
        }

        fn open(&mut self) -> Drive {
            self.open_after(0)
        }

        fn open_after(&mut self, made: u64) -> Drive {
            let size = self.size;
            Drive::open(self, size, made).unwrap()
        }

        /// Everything on it by path, with the content of files. Fails if
        /// something is damaged.
        fn all(&mut self) -> Res<BTreeMap<String, Vec<u8>>> {
            let (mut d, mut all, mut left) = (self.open(), BTreeMap::new(), vec![String::new()]);
            while let Some(path) = left.pop() {
                let folder = d.find(self, &path)?;
                for e in d.list(self, folder)? {
                    let path = format!("{path}\\{}", e.name);
                    let number = d.find(self, &path)?;
                    if e.about.attributes & attribute::DIRECTORY != 0 {
                        left.push(path.clone());
                        all.insert(path, Vec::new());
                    } else {
                        all.insert(path, d.read(self, number, 0, e.about.size as usize)?);
                    }
                }
            }
            Ok(all)
        }
    }

    /// Bytes that tell files and their places from each other.
    fn content(seed: u8, bytes: usize) -> Vec<u8> {
        (0..bytes).map(|i| (i / 256) as u8 ^ (i as u8).wrapping_mul(7) ^ seed).collect()
    }

    fn make(d: &mut Drive, disk: &mut dyn Storage, path: &str, data: &[u8]) {
        let file = d.create(disk, path, false, 0, NOW).unwrap();
        d.write(disk, file, 0, data, NOW).unwrap();
        d.leave(disk, file).unwrap();
    }

    /// Do something with a drive that stops after 0, 1, 2 and more writes, and
    /// look at what is on it then, until it does not stop any more.
    fn cut(
        prepare: impl Fn(&mut Drive, &mut dyn Storage),
        act: impl Fn(&mut Drive, &mut dyn Storage) -> Res<()>,
        look: impl Fn(&str, BTreeMap<String, Vec<u8>>, bool),
    ) {
        for kind in KINDS {
            let mut before = Sheet::new(kind);
            let mut d = before.open();
            make(&mut d, &mut before, "\\Bystander", &content(9, 3 * CLUSTER));
            prepare(&mut d, &mut before);
            for writes in 0.. {
                let mut sheet = Sheet { writes, ..before.clone() };
                let mut d = sheet.open();
                let done = act(&mut d, &mut sheet).is_ok();
                sheet.writes = usize::MAX;
                let what = format!("{kind:?} after {writes} writes");
                let all = sheet.all().unwrap_or_else(|e| panic!("{what}: damaged, {e:#x}"));
                assert!(all["\\Bystander"] == content(9, 3 * CLUSTER), "{what}: another file changed");
                look(&what, all, done);
                if done {
                    assert!(writes > 0);
                    break;
                }
            }
        }
    }

    #[test]
    fn a_file_that_grows_is_whole_after_every_write() {
        let old = content(1, CLUSTER + 100);
        let new = content(1, 5 * CLUSTER);
        let act = |d: &mut Drive, disk: &mut dyn Storage| {
            let file = d.find(disk, "\\File")?;
            // Clusters in a later part of the table, and then in an earlier one.
            for (at, search) in [(old.len(), 3 * TOGETHER), (2 * CLUSTER, 5 * TOGETHER - 1), (4 * CLUSTER, TOGETHER)] {
                d.search = search;
                d.write(disk, file, at as u64, &new[at..at + CLUSTER - at % CLUSTER], NOW)?;
            }
            d.search = 6 * TOGETHER - 1;
            d.write(disk, file, 3 * CLUSTER as u64, &new[3 * CLUSTER..], NOW)
        };
        cut(
            |d, disk| make(d, disk, "\\File", &old),
            act,
            |what, all, done| {
                let file = &all["\\File"];
                assert!(file.len() >= old.len() && file[..old.len()] == old, "{what}: what was there is gone");
                assert!(!done || *file == new, "{what}: it was not written");
            },
        );
    }

    #[test]
    fn a_file_that_gets_shorter_is_whole_after_every_write() {
        let old = content(2, 6 * CLUSTER);
        cut(
            |d, disk| {
                let file = d.create(disk, "\\File", false, 0, NOW).unwrap();
                // What is let go is in an earlier part of the table than what
                // stays, and in a later one.
                for (at, end, search) in
                    [(0, 2, 5 * TOGETHER - 1), (2, 3, 7 * TOGETHER - 2), (3, 5, 2 * TOGETHER - 1), (5, 6, 8 * TOGETHER)]
                {
                    d.search = search;
                    d.write(disk, file, (at * CLUSTER) as u64, &old[at * CLUSTER..end * CLUSTER], NOW).unwrap();
                }
                d.leave(disk, file).unwrap();
            },
            |d, disk| {
                let file = d.find(disk, "\\File")?;
                d.resize(disk, file, 2 * CLUSTER as u64 + 5)?;
                d.resize(disk, file, 0)
            },
            |what, all, done| {
                let file = &all["\\File"];
                assert!(*file == old[..file.len()], "{what}: it has something else");
                assert!([0, 2 * CLUSTER + 5, old.len()].contains(&file.len()) && (!done || file.is_empty()), "{what}");
            },
        );
    }

    #[test]
    fn a_directory_that_grows_is_whole_after_every_write() {
        cut(
            |d, disk| {
                let folder = d.create(disk, "\\f", true, 0, NOW).unwrap();
                d.leave(disk, folder).unwrap();
                // It is full with these, or with the parts of their names.
                let count = CLUSTER / d.place.kind.entry() / if d.is_fatx() { 1 } else { 3 };
                for i in 0..count {
                    make(d, disk, &format!("\\f\\Something {i:010}"), &[i as u8]);
                }
            },
            |d, disk| {
                d.search = 4 * TOGETHER;
                let folder = d.create(disk, "\\f\\New folder", true, 0, NOW)?;
                d.leave(disk, folder)?;
                let file = d.create(disk, "\\f\\New folder\\File", false, 0, NOW)?;
                d.write(disk, file, 0, &[5; 10], NOW)
            },
            |what, all, done| {
                let old = all.iter().filter(|(path, _)| path.starts_with("\\f\\Something")).count();
                assert!(old >= CLUSTER / 64 / 2 && (0..old).all(|i| all[&format!("\\f\\Something {i:010}")] == [i as u8]), "{what}");
                assert!(!done || all["\\f\\New folder\\File"] == [5; 10], "{what}: it was not written");
            },
        );
    }

    #[test]
    fn a_file_that_takes_the_place_of_another_leaves_one_of_them_after_every_write() {
        let (old, new) = (content(3, 3 * CLUSTER), content(4, 2 * CLUSTER));
        let act = |d: &mut Drive, disk: &mut dyn Storage| {
            let file = d.create(disk, "\\Saves\\Temporary", false, 0, NOW)?;
            d.write(disk, file, 0, &new, NOW)?;
            d.rename(disk, file, "\\Saves\\Save.dat", true)?;
            d.leave(disk, file)
        };
        cut(
            |d, disk| {
                let folder = d.create(disk, "\\Saves", true, 0, NOW).unwrap();
                d.leave(disk, folder).unwrap();
                make(d, disk, "\\Saves\\Save.dat", &old);
            },
            act,
            |what, all, done| {
                assert!([&old, &new].contains(&&all["\\Saves\\Save.dat"]), "{what}: both are gone");
                assert!(!done || all["\\Saves\\Save.dat"] == new && all.len() == 3, "{what}: it was not written");
            },
        );
    }

    #[test]
    fn a_file_that_is_moved_or_deleted_does_so_whole_after_every_write() {
        let data = content(5, 3 * CLUSTER);
        cut(
            |d, disk| {
                let folder = d.create(disk, "\\Folder", true, 0, NOW).unwrap();
                d.leave(disk, folder).unwrap();
                make(d, disk, "\\Folder\\Some file", &data);
                make(d, disk, "\\Folder\\Other", &data);
            },
            |d, disk| {
                let file = d.find(disk, "\\Folder\\Some file")?;
                d.rename(disk, file, "\\Folder\\Some name", false)?;
                d.rename(disk, file, "\\Moved here", false)?;
                let other = d.find(disk, "\\Folder\\Other")?;
                d.doom(disk, other, true)?;
                d.leave(disk, other)
            },
            |what, all, done| {
                let names = ["\\Folder\\Some file", "\\Folder\\Some name", "\\Moved here"];
                let found: Vec<_> = names.iter().filter_map(|n| all.get(*n)).collect();
                assert!(!found.is_empty() && found.iter().all(|f| **f == data), "{what}: it is gone");
                assert!(all.get("\\Folder\\Other").is_none_or(|f| *f == data), "{what}: the other is damaged");
                assert!(!done || all.len() == 3 && all.contains_key("\\Moved here"), "{what}: {:?}", all.keys());
            },
        );
    }

    #[test]
    fn a_fat32_drive_keeps_names_as_they_were_given() {
        let mut sheet = Sheet::new(Kind::Fat32);
        let mut d = sheet.open();
        // The second and third would get the same short name.
        let names = ["name.txt", "Xbox360", "A long name.data", "A long name.dat", "UPPER.TXT", "under_score", "thirteen char", ".hidden"];
        for (i, name) in names.iter().enumerate() {
            make(&mut d, &mut sheet, name, &[i as u8; 5]);
        }
        let folder = d.create(&mut sheet, "\\Xbox 360", true, 2, NOW).unwrap();
        assert_eq!(d.about(folder).unwrap().attributes, attribute::DIRECTORY | 2);
        assert_eq!(d.create(&mut sheet, "\\what?", false, 0, NOW), Err(status::OBJECT_NAME_INVALID));
        let all = sheet.all().unwrap();
        assert_eq!(all.len(), names.len() + 1);
        assert!(names.iter().enumerate().all(|(i, name)| all[&format!("\\{name}")] == [i as u8; 5]));
        let root = sheet.read(d.place.at(2), 64).unwrap();
        assert_eq!((&root[..13], &root[32..34]), (b"NAME    TXT\x20\x18".as_slice(), b"AX".as_slice()), "as a console writes them");
        // What is left of a name is not taken for that of the next file.
        let file = d.find(&mut sheet, "\\A long name.data").unwrap();
        sheet.write(d.nodes[&file].item.at, &[GONE]).unwrap();
        make(&mut d, &mut sheet, "short", &[]);
        assert!(sheet.all().unwrap().contains_key("\\short"));
    }

    #[test]
    fn a_file_of_a_volume_that_is_gone_is_not_taken_for_a_new_one() {
        let mut sheet = Sheet::new(Kind::Wide);
        let mut d = sheet.open();
        make(&mut d, &mut sheet, "\\a", &[1]);
        let old = d.find(&mut sheet, "\\a").unwrap();
        let mut d = sheet.open_after(d.made);
        d.find(&mut sheet, "\\a").unwrap();
        assert_eq!(d.read(&mut sheet, old, 0, 1), Err(status::DEVICE_REMOVED));
    }

    /// The place of a volume on a hard drive.
    fn storage(disk: &DiskImage) -> (u64, u64) {
        (fatx::STORAGE, disk.sectors * 512 - fatx::STORAGE)
    }

    /// Do something with the files in a part of a drive as it is now.
    fn on<T>(disk: &mut DiskImage, part: (u64, u64), act: impl FnOnce(&mut Drive, &mut dyn Storage) -> T) -> T {
        let mut row = Row { disk, parts: &[part] };
        let mut d = Drive::open(&mut row, part.1, 0).unwrap();
        act(&mut d, &mut row)
    }

    fn names(drive: &mut Drive, disk: &mut dyn Storage, path: &str) -> Vec<String> {
        let folder = drive.find(disk, path).unwrap();
        let names = drive.list(disk, folder).unwrap().into_iter().map(|e| e.name).collect();
        drive.leave(disk, folder).unwrap();
        names
    }

    #[test]
    fn what_is_written_is_there_when_the_drive_is_opened_again() {
        let (_folder, mut disk) = hard_drive("again");
        let part = storage(&disk);
        let data: Vec<u8> = (0..100_000u32).map(|i| (i / 7) as u8).collect();
        on(&mut disk, part, |d, disk| {
            let folder = d.create(disk, "\\Content", true, 0, NOW).unwrap();
            d.leave(disk, folder).unwrap();
            let file = d.create(disk, "\\content\\Save", false, 0, NOW).unwrap();
            d.write(disk, file, 0, &data[..50_001], NOW).unwrap();
            d.write(disk, file, 50_001, &data[50_001..], NOW).unwrap();
            d.write(disk, file, 777, &[9; 5], NOW).unwrap();
            d.leave(disk, file).unwrap();
        });
        let free = on(&mut disk, part, |d, disk| {
            let file = d.find(disk, "\\CONTENT\\SAVE").unwrap();
            assert_eq!(d.about(file).unwrap().size, data.len() as u64);
            assert_eq!(d.read(disk, file, 782, 60_000).unwrap(), data[782..60_782]);
            assert_eq!(d.read(disk, file, 776, 7).unwrap(), [data[776], 9, 9, 9, 9, 9, data[782]]);
            assert_eq!(names(d, disk, "\\Content"), ["Save"]);
            d.room()[1] * d.cluster() as u64
        });
        // What the rest of the emulator makes of it.
        assert_eq!(Volume::open(&mut disk).unwrap().free_bytes(), free);
    }

    #[test]
    fn a_volume_of_a_game_is_found_in_its_part_of_the_drive() {
        const PART: (u64, u64) = (0x8_0000, 0x8000_0000);
        let (_folder, mut disk) = hard_drive("part");
        assert!(Drive::open(&mut Row { disk: &mut disk, parts: &[PART] }, PART.1, 0).is_none());
        // Games format it on their own: a header, a table and an empty folder.
        let (sectors, copies) = (32u32, 1u32);
        let mut header = [0xFF; 512];
        header[..16].copy_from_slice(&[b"XTAF".as_slice(), &[1; 4], &sectors.to_be_bytes(), &copies.to_be_bytes()].concat());
        disk.write(PART.0 / 512, &header).unwrap();
        let mut table = [0; 512];
        table[..8].copy_from_slice(&[0xFFFF_FFF8u32.to_be_bytes(), LAST.to_be_bytes()].concat());
        disk.write((PART.0 + 0x1000) / 512, &table).unwrap();
        let root = Place::open(&mut Row { disk: &mut disk, parts: &[PART] }, PART.1).unwrap().at(1);
        disk.write((PART.0 + root) / 512, &[0xFF; 0x4000]).unwrap();

        on(&mut disk, PART, |d, disk| make(d, disk, "\\kept", &[5; 0x9000]));
        on(&mut disk, PART, |d, disk| assert_eq!(names(d, disk, "\\"), ["kept"]));
        let part = storage(&disk);
        on(&mut disk, part, |d, disk| assert_eq!(names(d, disk, "\\"), ["name.txt"]));
    }

    #[test]
    fn a_deleted_file_gives_its_room_back_once_it_is_closed() {
        for kind in KINDS {
            let mut sheet = Sheet::new(kind);
            let (mut d, disk) = (sheet.open(), &mut sheet);
            let before = d.room();
            let file = d.create(disk, "\\a", false, 0, NOW).unwrap();
            d.write(disk, file, 0, &[1; 0x9000], NOW).unwrap();
            d.doom(disk, file, true).unwrap();
            assert_eq!(d.read(disk, file, 0, 1), Ok(vec![1]));
            assert_eq!(d.find(disk, "\\a"), Err(status::DELETE_PENDING));
            d.leave(disk, file).unwrap();
            assert_eq!(d.find(disk, "\\a"), Err(status::OBJECT_NAME_NOT_FOUND));
            assert_eq!(d.room(), before);
            assert_eq!(disk.open().room(), before);
        }
    }

    #[test]
    fn a_directory_grows_past_one_cluster_and_is_deleted_only_when_empty() {
        for kind in KINDS {
            let mut sheet = Sheet::new(kind);
            let (mut d, disk) = (sheet.open(), &mut sheet);
            let folder = d.create(disk, "\\f", true, 0, NOW).unwrap();
            let count = d.cluster() / kind.entry() + 3;
            for i in 0..count {
                make(&mut d, disk, &format!("\\f\\{i}"), &[]);
            }
            assert_eq!(names(&mut d, disk, "\\f").len(), count);
            assert_eq!(d.doom(disk, folder, true), Err(status::DIRECTORY_NOT_EMPTY));
            for i in 0..count {
                let file = d.find(disk, &format!("\\f\\{i}")).unwrap();
                d.doom(disk, file, true).unwrap();
                d.leave(disk, file).unwrap();
            }
            d.doom(disk, folder, true).unwrap();
            d.leave(disk, folder).unwrap();
            assert_eq!(names(&mut d, disk, "\\"), [""; 0]);
        }
    }

    #[test]
    fn a_folder_cannot_be_moved_into_itself() {
        for kind in KINDS {
            let mut sheet = Sheet::new(kind);
            let (mut d, disk) = (sheet.open(), &mut sheet);
            for path in ["\\a", "\\a\\b", "\\a\\b\\c"] {
                let folder = d.create(disk, path, true, 0, NOW).unwrap();
                d.leave(disk, folder).unwrap();
            }
            let folder = d.find(disk, "\\a").unwrap();
            for path in ["\\a\\new", "\\a\\b\\new", "\\a\\b\\c\\new"] {
                assert_eq!(d.rename(disk, folder, path, false), Err(status::ACCESS_DENIED), "{path}");
            }
            let folder = d.find(disk, "\\a\\b\\c").unwrap();
            d.rename(disk, folder, "\\a\\new", false).unwrap();
        }
    }

    #[test]
    fn a_file_keeps_the_date_of_a_change_in_its_middle() {
        const LATER: u64 = NOW + 60 * 10_000_000;
        for kind in KINDS {
            let mut sheet = Sheet::new(kind);
            let (mut d, disk) = (sheet.open(), &mut sheet);
            make(&mut d, disk, "\\save", &[1; 5]);
            let file = d.find(disk, "\\save").unwrap();
            d.write(disk, file, 1, &[2], LATER).unwrap();
            d.leave(disk, file).unwrap();
            let file = d.find(disk, "\\save").unwrap();
            assert_eq!(d.about(file).unwrap().date, date(fat_date(LATER)));
        }
    }

    #[test]
    fn a_file_can_get_another_name_and_size() {
        for kind in KINDS {
            let mut sheet = Sheet::new(kind);
            let (mut d, disk) = (sheet.open(), &mut sheet);
            make(&mut d, disk, "\\name.txt", &[]);
            let file = d.create(disk, "\\old", false, 0, NOW).unwrap();
            d.write(disk, file, 0, &[7; 0x5000], NOW).unwrap();
            assert_eq!(d.rename(disk, file, "\\name.txt", false), Err(status::OBJECT_NAME_COLLISION));
            d.rename(disk, file, "\\new", false).unwrap();
            d.resize(disk, file, 3).unwrap();
            d.leave(disk, file).unwrap();
            let mut d = disk.open();
            assert_eq!(names(&mut d, disk, "\\"), ["name.txt", "new"]);
            let file = d.find(disk, "\\new").unwrap();
            assert_eq!(d.read(disk, file, 0, 3), Ok(vec![7; 3]));
            assert_eq!(d.create(disk, "\\none\\a", false, 0, NOW), Err(status::OBJECT_PATH_NOT_FOUND));
            let long = "\\a name that is longer than a name can ever be";
            let made = d.create(disk, long, false, 0, NOW).map(|_| ());
            assert_eq!(made, if kind.is_fatx() { Err(status::OBJECT_NAME_INVALID) } else { Ok(()) });
        }
    }
}
