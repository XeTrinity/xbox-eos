//! How a volume keeps its table of clusters and its directories.
//!
//! The console's own way is FATX, which the Free60 wiki describes. A directory
//! is a list of entries of 64 bytes: length of the name, attributes, name,
//! first cluster, size, and dates (made, written, read).
//!
//! A USB drive as a whole has FAT32, as in Microsoft's "FAT32 File System
//! Specification". Entries have 32 bytes, and names that do not fit have more
//! of them in front. Of the two copies of the table the console only keeps the
//! first up to date (observed).

use xe_machine::disk_image::SECTOR;

use crate::kernel::status;
use crate::storage::{Res, Storage};

/// First byte of an entry that is not in use any more.
pub const GONE: u8 = 0xE5;
/// In the table: free, and the last of a file.
pub const FREE: u32 = 0;
pub const LAST: u32 = 0xFFFF_FFFF;
/// Entries of the table from here on do not lead to another cluster.
const NO_CLUSTER: u32 = 0xFFFF_FFF0;
pub const DIRECTORY: u8 = 0x10;
/// Only FAT32 has this one: the file was changed since it was last copied.
const ARCHIVE: u8 = 0x20;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Kind {
    /// FATX with two bytes for a cluster.
    #[default]
    Narrow,
    /// FATX with four.
    Wide,
    Fat32,
}

/// Where things are in an entry of FATX.
mod fatx {
    pub const ATTRIBUTES: usize = 1;
    pub const NAME: usize = 2;
    pub const LONGEST: usize = 42;
    pub const FIRST: usize = 44;
    pub const SIZE: usize = 48;
    pub const DATES: usize = 52;
}

/// Where things are in an entry of FAT32.
mod fat32 {
    pub const ATTRIBUTES: usize = 11;
    /// Which parts of a short name are to be shown in small letters.
    pub const SMALL: usize = 12;
    pub const SMALL_NAME: u8 = 8;
    pub const SMALL_ENDING: u8 = 0x10;
    pub const MADE: usize = 14;
    pub const READ: usize = 18;
    pub const FIRST_HIGH: usize = 20;
    pub const WRITTEN: usize = 22;
    pub const FIRST_LOW: usize = 26;
    pub const SIZE: usize = 28;
    /// Attributes of the name of the volume, and of a part of a long name.
    pub const LABEL: u8 = 8;
    pub const LONG: u8 = 0xF;
    /// In a part of a long name: of which short name, and its characters.
    pub const SUM: usize = 13;
    pub const LETTERS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
    pub const END_OF_NAME: u8 = 0x40;
    pub const LONGEST: usize = 255;
}

/// A file or directory as its directory has it.
#[derive(Clone, Default)]
pub struct Item {
    /// Where its entry is; 0 for the outermost directory.
    pub at: u64,
    /// Where the parts of its long name are.
    pub long: Vec<u64>,
    pub name: String,
    pub short: [u8; 11],
    pub attributes: u8,
    pub first: u32,
    pub size: u32,
    /// When it was made, written and read, as FAT has dates.
    pub dates: [u32; 3],
}

xe_state::state!(Item { at, long, name, short, attributes, first, size, dates });

impl Item {
    pub fn is_folder(&self) -> bool {
        self.attributes & DIRECTORY != 0
    }
}

/// Where the parts of a volume are, and its table.
#[derive(Default)]
pub struct Place {
    pub kind: Kind,
    pub table: u64,
    /// The first cluster, and the number that has.
    pub data: u64,
    pub lowest: u32,
    pub root: u32,
    /// Bytes of a cluster.
    pub cluster: usize,
    /// For each cluster the one after it.
    pub fat: Vec<u32>,
}

fn be32(b: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(*b[at..].first_chunk().unwrap())
}

fn le16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(*b[at..].first_chunk().unwrap())
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(*b[at..].first_chunk().unwrap())
}

impl Kind {
    pub fn is_fatx(self) -> bool {
        self != Kind::Fat32
    }

    /// Bytes for a cluster in the table.
    pub fn width(self) -> usize {
        if self == Kind::Narrow { 2 } else { 4 }
    }

    /// Bytes of an entry of a directory.
    pub fn entry(self) -> usize {
        if self.is_fatx() { 64 } else { 32 }
    }

    /// What a new directory is full of.
    pub fn blank(self) -> u8 {
        if self.is_fatx() { 0xFF } else { 0 }
    }

    /// Whether an entry with this first byte and all after it are not in use.
    pub fn ends(self, first: u8) -> bool {
        first == 0 || self.is_fatx() && first == 0xFF
    }

    fn link(self, b: &[u8]) -> u32 {
        let (v, most) = match self {
            Kind::Narrow => (u16::from_be_bytes([b[0], b[1]]) as u32, 0xFFFF),
            Kind::Wide => (be32(b, 0), u32::MAX),
            Kind::Fat32 => (le32(b, 0) & 0x0FFF_FFFF, 0x0FFF_FFFF),
        };
        // The special values are the same but for their length.
        if v >= NO_CLUSTER & most { v | !most } else { v }
    }

    /// Part of the table as it is on the drive.
    pub fn links(self, fat: &[u32]) -> Vec<u8> {
        match self {
            Kind::Narrow => fat.iter().flat_map(|&n| (n as u16).to_be_bytes()).collect(),
            Kind::Wide => fat.iter().flat_map(|n| n.to_be_bytes()).collect(),
            Kind::Fat32 => fat.iter().flat_map(|n| (n & 0x0FFF_FFFF).to_le_bytes()).collect(),
        }
    }
}

impl Place {
    /// Of the volume in a place of this size. None if there is none.
    pub fn open(disk: &mut dyn Storage, size: u64) -> Option<Place> {
        let start = disk.read(0, SECTOR).ok()?;
        if start.starts_with(b"XTAF") { Place::fatx(disk, size, &start) } else { Place::fat32(disk, size, &start) }
    }

    fn fatx(disk: &mut dyn Storage, size: u64, start: &[u8]) -> Option<Place> {
        const PAGE: u64 = 0x1000;
        /// Volumes with fewer clusters have the narrow table.
        const WIDE: u64 = 0xFFF0;
        const ROOT: u32 = 1;
        let cluster = be32(start, 8) as u64 * SECTOR as u64;
        if !cluster.is_power_of_two() || be32(start, 12) != ROOT {
            return None;
        }
        let count = size / cluster;
        let kind = if count < WIDE { Kind::Narrow } else { Kind::Wide };
        let table = ((count + 1) * kind.width() as u64).next_multiple_of(PAGE);
        let entries = 1 + size.checked_sub(PAGE + table)? / cluster;
        Place { kind, table: PAGE, data: PAGE + table, lowest: 1, root: ROOT, cluster: cluster as usize, fat: Vec::new() }
            .load(disk, entries)
    }

    fn fat32(disk: &mut dyn Storage, size: u64, start: &[u8]) -> Option<Place> {
        const SIGN: [u8; 2] = [0x55, 0xAA];
        const LOWEST: u32 = 2;
        if start[510..] != SIGN || &start[82..87] != b"FAT32" || le16(start, 11) as usize != SECTOR || !start[13].is_power_of_two() {
            return None;
        }
        let (cluster, before, copies, length) = (start[13] as u64, le16(start, 14) as u64, start[16] as u64, le32(start, 36) as u64);
        let (sectors, data) = ((le32(start, 32) as u64).min(size / SECTOR as u64), before + copies * length);
        let count = sectors.checked_sub(data)? / cluster;
        let entries = (count + LOWEST as u64).min(length * SECTOR as u64 / Kind::Fat32.width() as u64);
        let place = Place {
            kind: Kind::Fat32,
            table: before * SECTOR as u64,
            data: data * SECTOR as u64,
            lowest: LOWEST,
            root: le32(start, 44),
            cluster: cluster as usize * SECTOR,
            fat: Vec::new(),
        };
        place.load(disk, entries.max(LOWEST as u64))
    }

    fn load(mut self, disk: &mut dyn Storage, entries: u64) -> Option<Place> {
        let raw = disk.read(self.table, entries as usize * self.kind.width()).ok()?;
        self.fat = raw.chunks_exact(self.kind.width()).map(|b| self.kind.link(b)).collect();
        Some(self)
    }

    pub fn at(&self, cluster: u32) -> u64 {
        self.data + (cluster - self.lowest) as u64 * self.cluster as u64
    }

    /// The clusters of a file, by its first.
    pub fn chain(&self, first: u32) -> Res<Vec<u32>> {
        let (mut all, mut at) = (Vec::new(), first);
        while at < LAST & !7 && !(at == FREE && all.is_empty()) {
            let next = self.fat.get(at as usize).filter(|&&n| n != FREE && at >= self.lowest).ok_or(status::DISK_CORRUPT)?;
            if all.len() >= self.fat.len() {
                return Err(status::DISK_CORRUPT);
            }
            all.push(at);
            at = *next;
        }
        Ok(all)
    }

    /// What is in the directory with these clusters.
    pub fn items(&self, disk: &mut dyn Storage, clusters: &[u32]) -> Res<Vec<Item>> {
        let (mut all, mut long) = (Vec::new(), LongName::default());
        for &cluster in clusters {
            let bytes = disk.read(self.at(cluster), self.cluster)?;
            for (at, e) in (self.at(cluster)..).step_by(self.kind.entry()).zip(bytes.chunks_exact(self.kind.entry())) {
                if self.kind.ends(e[0]) {
                    return Ok(all);
                }
                let item = if self.kind.is_fatx() { fatx_item(e) } else { long.item(at, e) };
                all.extend(item.map(|i| Item { at, ..i }));
            }
        }
        Ok(all)
    }

    /// Write what is known about a file to its entry.
    pub fn put(&self, entry: &mut [u8], item: &Item) {
        if self.kind.is_fatx() {
            entry[fatx::ATTRIBUTES] = item.attributes;
            entry[fatx::FIRST..][..4].copy_from_slice(&item.first.to_be_bytes());
            entry[fatx::SIZE..][..4].copy_from_slice(&item.size.to_be_bytes());
            entry[fatx::DATES..].copy_from_slice(item.dates.map(u32::to_be_bytes).as_flattened());
            return;
        }
        let ([high, low], day) = ([item.first >> 16, item.first].map(|v| (v as u16).to_le_bytes()), (item.dates[2] >> 16) as u16);
        entry[fat32::ATTRIBUTES] = item.attributes;
        entry[fat32::MADE..][..4].copy_from_slice(&item.dates[0].to_le_bytes());
        entry[fat32::READ..][..2].copy_from_slice(&day.to_le_bytes());
        entry[fat32::FIRST_HIGH..][..2].copy_from_slice(&high);
        entry[fat32::WRITTEN..][..4].copy_from_slice(&item.dates[1].to_le_bytes());
        entry[fat32::FIRST_LOW..][..2].copy_from_slice(&low);
        entry[fat32::SIZE..][..4].copy_from_slice(&item.size.to_le_bytes());
    }

    /// The attributes of something new.
    pub fn attributes(&self, folder: bool, wanted: u8) -> u8 {
        let archive = if self.kind.is_fatx() { 0 } else { ARCHIVE };
        wanted | if folder { DIRECTORY } else { archive }
    }

    /// The entries for a new file next to `others`: the last is its own, and
    /// those before it have the parts of its long name.
    pub fn entries(&self, name: &str, others: &[Item]) -> Res<Vec<Vec<u8>>> {
        if self.kind.is_fatx() {
            let fine = (1..=fatx::LONGEST).contains(&name.len()) && name.bytes().all(|b| (0x20..0x7F).contains(&b));
            let mut entry = vec![0xFF; self.kind.entry()];
            entry[0] = name.len() as u8;
            entry
                .get_mut(fatx::NAME..fatx::NAME + name.len())
                .filter(|_| fine)
                .ok_or(status::OBJECT_NAME_INVALID)?
                .copy_from_slice(name.as_bytes());
            return Ok(vec![entry]);
        }
        let letters: Vec<u16> = name.encode_utf16().collect();
        let fine = |c: char| c >= ' ' && !"\"*/:<>?\\|".contains(c);
        if !(1..=fat32::LONGEST).contains(&letters.len()) || !name.chars().all(fine) || name.ends_with(['.', ' ']) {
            return Err(status::OBJECT_NAME_INVALID);
        }
        let mut entry = vec![0; self.kind.entry()];
        if let Some((short, small)) = short_name(name) {
            entry[..11].copy_from_slice(&short);
            entry[fat32::SMALL] = small;
            return Ok(vec![entry]);
        }
        let short = (0..=u16::MAX).map(|n| made_up_name(name, n)).find(|s| others.iter().all(|o| o.short != *s));
        let short = short.ok_or(status::OBJECT_NAME_COLLISION)?;
        entry[..11].copy_from_slice(&short);
        let count = letters.len().div_ceil(fat32::LETTERS.len());
        let part = |i: usize| {
            let mut e = vec![0; self.kind.entry()];
            (e[0], e[fat32::ATTRIBUTES], e[fat32::SUM]) = (i as u8 + 1, fat32::LONG, sum(&short));
            if i + 1 == count {
                e[0] |= fat32::END_OF_NAME;
            }
            let rest = letters[i * fat32::LETTERS.len()..].iter().copied().chain([0]).chain(std::iter::repeat(0xFFFF));
            for (at, letter) in fat32::LETTERS.into_iter().zip(rest) {
                e[at..at + 2].copy_from_slice(&letter.to_le_bytes());
            }
            e
        };
        Ok((0..count).rev().map(part).chain([entry]).collect())
    }

    /// What a new directory has in it: in FAT32 itself and the one it is in.
    pub fn new_directory(&self, item: &Item, parent: u32) -> Vec<u8> {
        let mut bytes = vec![self.kind.blank(); self.cluster];
        if !self.kind.is_fatx() {
            let parent = if parent == self.root { 0 } else { parent };
            for (e, (name, first)) in bytes.chunks_exact_mut(self.kind.entry()).zip([(".", item.first), ("..", parent)]) {
                e[..11].fill(b' ');
                e[..name.len()].copy_from_slice(name.as_bytes());
                self.put(e, &Item { first, attributes: DIRECTORY, size: 0, ..item.clone() });
            }
        }
        bytes
    }
}

fn fatx_item(e: &[u8]) -> Option<Item> {
    let length = e[0] as usize;
    (1..=fatx::LONGEST).contains(&length).then(|| Item {
        name: e[fatx::NAME..][..length].iter().map(|&b| b as char).collect(),
        attributes: e[fatx::ATTRIBUTES],
        first: be32(e, fatx::FIRST),
        size: be32(e, fatx::SIZE),
        dates: [0, 4, 8].map(|i| be32(e, fatx::DATES + i)),
        ..Item::default()
    })
}

/// The parts of a long name that have been seen in a directory.
#[derive(Default)]
struct LongName {
    places: Vec<u64>,
    letters: Vec<u16>,
    sum: u8,
}

impl LongName {
    /// The file that an entry is for, if it is for one.
    fn item(&mut self, at: u64, e: &[u8]) -> Option<Item> {
        if e[0] != GONE && e[fat32::ATTRIBUTES] & 0x3F == fat32::LONG {
            if e[0] & fat32::END_OF_NAME != 0 {
                *self = LongName { sum: e[fat32::SUM], ..LongName::default() };
            }
            // The end of the name comes first.
            self.places.push(at);
            self.letters.splice(0..0, fat32::LETTERS.map(|i| le16(e, i)));
            return None;
        }
        let long = std::mem::take(self);
        if [GONE, b'.'].contains(&e[0]) || e[fat32::ATTRIBUTES] & fat32::LABEL != 0 {
            return None;
        }
        let short = *e.first_chunk().unwrap();
        // It can be left over from another file.
        let belongs = !long.places.is_empty() && long.sum == sum(&short);
        let name = || String::from_utf16_lossy(long.letters.split(|&c| c == 0).next().unwrap_or_default());
        Some(Item {
            name: if belongs { name() } else { shown(&short, e[fat32::SMALL]) },
            long: if belongs { long.places.clone() } else { Vec::new() },
            short,
            attributes: e[fat32::ATTRIBUTES],
            first: (le16(e, fat32::FIRST_HIGH) as u32) << 16 | le16(e, fat32::FIRST_LOW) as u32,
            size: le32(e, fat32::SIZE),
            dates: [le32(e, fat32::MADE), le32(e, fat32::WRITTEN), (le16(e, fat32::READ) as u32) << 16],
            ..Item::default()
        })
    }
}

/// What tells to which short name a long one belongs.
fn sum(short: &[u8; 11]) -> u8 {
    short.iter().fold(0u8, |sum, &b| sum.rotate_right(1).wrapping_add(b))
}

/// A short name as programs see it.
fn shown(short: &[u8; 11], small: u8) -> String {
    let part = |bytes: &[u8], small: bool| {
        let text: String = bytes.iter().map(|&b| b as char).collect();
        let text = text.trim_end().to_owned();
        if small { text.to_ascii_lowercase() } else { text }
    };
    let (name, ending) = (part(&short[..8], small & fat32::SMALL_NAME != 0), part(&short[8..], small & fat32::SMALL_ENDING != 0));
    if ending.is_empty() { name } else { name + "." + &ending }
}

fn may_be_short(c: char) -> bool {
    c.is_ascii_alphanumeric() || "!#$%&'()-@^_`{}~".contains(c)
}

/// A name that needs no long one, and which of its parts have small letters.
fn short_name(name: &str) -> Option<([u8; 11], u8)> {
    let (first, ending) = name.split_once('.').unwrap_or((name, ""));
    let mixed = |s: &str| s.contains(|c: char| c.is_ascii_lowercase()) && s.contains(|c: char| c.is_ascii_uppercase());
    let fits = (1..=8).contains(&first.len()) && ending.len() <= 3 && !(first.len() < name.len() && ending.is_empty());
    if !fits || mixed(first) || mixed(ending) || !first.chars().chain(ending.chars()).all(may_be_short) {
        return None;
    }
    let mut short = [b' '; 11];
    short[..first.len()].copy_from_slice(first.to_ascii_uppercase().as_bytes());
    short[8..8 + ending.len()].copy_from_slice(ending.to_ascii_uppercase().as_bytes());
    let small = |s: &str, bit| if s.contains(|c: char| c.is_ascii_lowercase()) { bit } else { 0 };
    Some((short, small(first, fat32::SMALL_NAME) | small(ending, fat32::SMALL_ENDING)))
}

/// A short name for one that has a long one. It looks like the console's: two
/// letters of the name, four digits and `~1` (observed). `n` makes another one.
fn made_up_name(name: &str, n: u16) -> [u8; 11] {
    let upper = |text: &str, most: usize| -> Vec<u8> {
        text.chars().filter(|&c| may_be_short(c)).take(most).map(|c| c.to_ascii_uppercase() as u8).collect()
    };
    let (first, ending) = name.rsplit_once('.').unwrap_or((name, ""));
    let digits = name.encode_utf16().fold(n, |sum, c| sum.wrapping_mul(37).wrapping_add(c));
    let mut short = [b' '; 11];
    let first = [upper(first, 2), format!("{digits:04X}~1").into_bytes()].concat();
    short[..first.len()].copy_from_slice(&first);
    let ending = upper(ending, 3);
    short[8..8 + ending.len()].copy_from_slice(&ending);
    short
}
