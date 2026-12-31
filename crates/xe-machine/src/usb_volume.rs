//! Where the console keeps its storage on a USB drive that it has formatted.
//!
//! Observed with kernel 17559. The drive is one FAT32 volume without a
//! partition table, and has a folder `Xbox360` with these files:
//!
//! - `Data0000`, 512 MB: what the console has signed about the drive, and a
//!   volume of its own.
//! - `Data0001`: the storage volume's header and table.
//! - `Data0002` and so on, 1 GB each but the last: the volume's data.
//!
//! The console makes them on an empty drive, so each is in one piece and the
//! data follows on from file to file. Nothing else is supported here.
//!
//! A console that has its system on another drive makes the volume alone when
//! it formats one, and has its folder `Content` right in there.

use std::io::{Error, ErrorKind, Result};

use crate::disk_image::{DiskImage, SECTOR};

#[derive(Debug, PartialEq)]
pub struct Place {
    pub table: u64,
    pub table_bytes: u64,
    pub data: u64,
    pub data_bytes: u64,
}

const ENTRY: usize = 32;
const DIRECTORY: u8 = 0x10;
/// The attributes of an entry with a part of a long name.
const LONG: u8 = 0x0F;
/// Where such an entry has its 13 characters.
const LETTERS: [usize; 13] = [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30];
const END: u32 = 0x0FFF_FFF8;
/// Far more than the console needs for its files.
const MOST_CLUSTERS: usize = 256;

fn strange() -> Error {
    Error::new(ErrorKind::InvalidData, "the USB drive has a layout that is not supported")
}

fn le16(b: &[u8], at: usize) -> u32 {
    u16::from_le_bytes([b[at], b[at + 1]]) as u32
}

fn le32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

struct Fat {
    table: u64,
    entries: u32,
    data: u64,
    /// Sectors in a cluster.
    cluster: u64,
}

struct Entry {
    name: String,
    directory: bool,
    first: u32,
    bytes: u64,
}

impl Fat {
    fn open(disk: &mut DiskImage) -> Result<Option<(Fat, u32)>> {
        let mut b = [0; SECTOR];
        disk.read(0, &mut b)?;
        if b[510..] != [0x55, 0xAA] || &b[82..87] != b"FAT32" {
            return Ok(None);
        }
        let (cluster, reserved, tables, size) = (b[13] as u64, le16(&b, 14) as u64, b[16] as u64, le32(&b, 36) as u64);
        if le16(&b, 11) as usize != SECTOR || !cluster.is_power_of_two() || size == 0 {
            return Err(strange());
        }
        let entries = (size * (SECTOR / 4) as u64).min(END as u64) as u32;
        let fat = Fat { table: reserved, entries, data: reserved + tables * size, cluster };
        Ok(Some((fat, le32(&b, 44))))
    }

    fn sector(&self, cluster: u32) -> Result<u64> {
        if !(2..self.entries).contains(&cluster) {
            return Err(strange());
        }
        Ok(self.data + (cluster as u64 - 2) * self.cluster)
    }

    fn links(&self, disk: &mut DiskImage, first: u32, count: usize) -> Result<Vec<u32>> {
        let skip = first as usize % (SECTOR / 4);
        let mut b = vec![0; ((skip + count) * 4).next_multiple_of(SECTOR)];
        disk.read(self.table + first as u64 / (SECTOR / 4) as u64, &mut b)?;
        Ok(b.as_chunks().0.iter().skip(skip).take(count).map(|e| u32::from_le_bytes(*e) & 0x0FFF_FFFF).collect())
    }

    fn list(&self, disk: &mut DiskImage, first: u32) -> Result<Vec<Entry>> {
        let (mut out, mut at) = (Vec::new(), first);
        let mut long: Vec<u16> = Vec::new();
        for _ in 0..MOST_CLUSTERS {
            let mut b = vec![0; self.cluster as usize * SECTOR];
            disk.read(self.sector(at)?, &mut b)?;
            for e in b.as_chunks::<ENTRY>().0 {
                match (e[0], e[11]) {
                    (0, _) => return Ok(out),
                    (0xE5, _) => long.clear(),
                    // The last part of the name comes first.
                    (_, LONG) => drop(long.splice(0..0, LETTERS.map(|i| le16(e, i) as u16))),
                    _ => {
                        let name = String::from_utf16_lossy(&long);
                        out.push(Entry {
                            name: name.split('\0').next().unwrap_or_default().into(),
                            directory: e[11] & DIRECTORY != 0,
                            first: le16(e, 20) << 16 | le16(e, 26),
                            bytes: le32(e, 28) as u64,
                        });
                        long.clear();
                    }
                }
            }
            at = self.links(disk, at, 1)?[0];
            if at >= END {
                return Ok(out);
            }
        }
        Err(strange())
    }

    /// The clusters a file has, if they lie in a row.
    fn clusters(&self, disk: &mut DiskImage, file: &Entry) -> Result<u32> {
        let count = file.bytes.div_ceil(self.cluster * SECTOR as u64) as u32;
        self.sector(file.first)?;
        let last = file.first.checked_add(count).filter(|&l| count > 0 && l <= self.entries).ok_or_else(strange)?;
        let links = self.links(disk, file.first, count as usize)?;
        let (end, rest) = links.split_last().ok_or_else(strange)?;
        let row = *end >= END && rest.iter().copied().eq(file.first + 1..last);
        row.then_some(count).ok_or_else(strange)
    }
}

/// Whether anything has formatted the drive.
pub fn formatted(disk: &mut DiskImage) -> Result<bool> {
    Fat::open(disk).map(|fat| fat.is_some())
}

/// None if the console has not made its files on the drive.
pub fn find(disk: &mut DiskImage) -> Result<Option<Place>> {
    let Some((fat, root)) = Fat::open(disk)? else { return Ok(None) };
    let root = fat.list(disk, root)?;
    let Some(folder) = root.iter().find(|e| e.directory && e.name == "Xbox360") else { return Ok(None) };
    let files = fat.list(disk, folder.first)?;
    let named = |n: usize| files.iter().find(|e| !e.directory && e.name == format!("Data{n:04}"));
    let (Some(table), Some(data)) = (named(1), named(2)) else { return Ok(None) };
    fat.clusters(disk, table)?;
    let (mut next, mut data_bytes) = (data.first, 0);
    let mut whole = true;
    for file in (2..).map_while(named) {
        if file.first != next || !whole {
            return Err(strange());
        }
        next += fat.clusters(disk, file)?;
        whole = file.bytes.is_multiple_of(fat.cluster * SECTOR as u64);
        data_bytes += file.bytes;
    }
    let byte = |e: &Entry| Ok::<_, Error>(fat.sector(e.first)? * SECTOR as u64);
    Ok(Some(Place { table: byte(table)?, table_bytes: table.bytes, data: byte(data)?, data_bytes }))
}
