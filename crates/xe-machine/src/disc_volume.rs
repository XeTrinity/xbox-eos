//! The file system in the game partition of a disc.

use crate::disc::BLOCK;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Result, Seek, SeekFrom};
use std::path::Path;
use std::result::Result as Res;

pub const MAGIC: &[u8; 20] = b"MICROSOFT*XBOX*MEDIA";
const VOLUME: u64 = 32 * BLOCK as u64;
/// Where the game partition starts: in an image of nothing else, on the three
/// generations of 360 discs, and on discs of the first Xbox.
const PARTITIONS: [u64; 5] = [0, 0xFD9_0000, THIRD_GENERATION, 0x89D8_0000, ORIGINAL_XBOX];
const THIRD_GENERATION: u64 = 0x208_0000;
const ORIGINAL_XBOX: u64 = 0x1830_0000;
pub const DIRECTORY: u8 = 0x10;
/// More entries than a folder of any game has.
const MOST_ENTRIES: usize = 65_536;

pub struct Volume {
    file: File,
    base: u64,
    blocks: u32,
    root: [u32; 2],
    /// When the disc was made, in units of 100 ns since 1601.
    pub date: u64,
}

/// A file or folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    /// The first block and the size in bytes.
    pub place: [u32; 2],
    pub attributes: u8,
}

impl Entry {
    pub fn is_folder(&self) -> bool {
        self.attributes & DIRECTORY != 0
    }
}

fn le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

/// What the header of the file system tells.
pub struct Header {
    /// The first block and the size of the root folder.
    pub root: [u32; 2],
    /// When the disc was made, in units of 100 ns since 1601.
    pub date: u64,
}

/// Bytes of the header.
pub const HEADER: usize = 36;

pub fn header(head: &[u8]) -> Option<Header> {
    let head: &[u8; HEADER] = head.first_chunk().filter(|h| h.starts_with(MAGIC))?;
    Some(Header { root: [le(head, 20), le(head, 24)], date: u64::from_le_bytes(*head.last_chunk().unwrap()) })
}

/// What is at a path. The empty path is the root folder. `read` returns what is
/// in a place.
pub fn entry<E>(root: [u32; 2], path: &str, mut read: impl FnMut([u32; 2]) -> Res<Vec<u8>, E>) -> Res<Option<Entry>, E> {
    let mut at = Entry { name: String::new(), place: root, attributes: DIRECTORY };
    for name in path.split('\\').filter(|n| !n.is_empty()) {
        if !at.is_folder() {
            return Ok(None);
        }
        let Some(next) = list(at.place, &mut read)?.into_iter().find(|e| e.name.eq_ignore_ascii_case(name)) else { return Ok(None) };
        at = next;
    }
    Ok(Some(at))
}

/// What is in a folder, by name.
pub fn list<E>([block, bytes]: [u32; 2], read: impl FnOnce([u32; 2]) -> Res<Vec<u8>, E>) -> Res<Vec<Entry>, E> {
    let folder = read([block, bytes.min(MOST_ENTRIES as u32 * 64)])?;
    let mut found = BTreeMap::new();
    // The entries form a tree; a damaged one may lead in circles.
    let mut left = vec![0usize];
    for _ in 0..MOST_ENTRIES {
        let Some(at) = left.pop() else { break };
        let Some(e) = folder.get(at..at + 14) else { continue };
        let branch = |at: usize| u16::from_le_bytes([e[at], e[at + 1]]);
        if branch(0) == 0xFFFF {
            continue;
        }
        if let Some(name) = folder.get(at + 14..at + 14 + e[13] as usize).filter(|n| !n.is_empty()) {
            let name: String = name.iter().map(|&b| b as char).collect();
            found.insert(name.to_ascii_uppercase(), Entry { name, place: [le(e, 4), le(e, 8)], attributes: e[12] });
        }
        left.extend([branch(0), branch(2)].into_iter().filter(|&b| b != 0).map(|b| b as usize * 4));
    }
    Ok(found.into_values().collect())
}

impl Volume {
    pub fn open(path: &Path) -> Result<Option<Volume>> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        for base in PARTITIONS.into_iter().filter(|b| b + VOLUME + BLOCK as u64 <= len) {
            let mut head = [0; HEADER];
            file.seek(SeekFrom::Start(base + VOLUME))?;
            file.read_exact(&mut head)?;
            if let Some(Header { root, date }) = header(&head) {
                let blocks = ((len - base) / BLOCK as u64).try_into().unwrap_or(u32::MAX);
                return Ok(Some(Volume { file, base, blocks, root, date }));
            }
        }
        Ok(None)
    }

    pub fn read(&mut self, [block, bytes]: [u32; 2], most: usize) -> Result<Vec<u8>> {
        self.read_part(block, 0, (bytes as usize).min(most))
    }

    /// Read `bytes` from `from` bytes behind the start of a block.
    pub fn read_part(&mut self, block: u32, from: u64, bytes: usize) -> Result<Vec<u8>> {
        let mut data = vec![0; bytes];
        self.file.seek(SeekFrom::Start(self.base + block as u64 * BLOCK as u64 + from))?;
        self.file.read_exact(&mut data)?;
        Ok(data)
    }

    /// Where a file in the root folder is, and its size.
    pub fn find(&mut self, name: &str) -> Result<Option<[u32; 2]>> {
        Ok(self.entry(name)?.filter(|e| !e.is_folder()).map(|e| e.place))
    }

    /// What is at a path. The empty path is the root folder.
    pub fn entry(&mut self, path: &str) -> Result<Option<Entry>> {
        entry(self.root, path, |place| self.read(place, usize::MAX))
    }

    /// What is in a folder, by name.
    pub fn list(&mut self, folder: [u32; 2]) -> Result<Vec<Entry>> {
        list(folder, |place| self.read(place, usize::MAX))
    }

    /// The block of the image the partition starts at.
    pub fn start(&self) -> u32 {
        (self.base / BLOCK as u64) as u32
    }

    /// Blocks in the partition.
    pub fn blocks(&self) -> u32 {
        self.blocks
    }

    pub fn original_xbox(&self) -> bool {
        self.base == ORIGINAL_XBOX
    }

    /// Whether it is one of the last kind of disc, which has more room.
    pub fn third_generation(&self) -> bool {
        self.base == THIRD_GENERATION
    }

    /// The number every program on a disc carries of the pressing it belongs
    /// to. `None` if the disc has no Xbox 360 program to start.
    pub fn media_id(&mut self) -> Result<Option<[u8; 16]>> {
        let Some([block, bytes]) = self.find("default.xex")? else { return Ok(None) };
        let xex = self.read([block, bytes], 1 << 20)?;
        let id = || {
            let security = u32::from_be_bytes(xex.strip_prefix(b"XEX2")?.get(12..16)?.try_into().unwrap()) as usize;
            xex.get(security.checked_add(0x140)?..)?.first_chunk().copied()
        };
        Ok(id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Branches count in steps of four bytes.
    fn entry(right: u16, block: u32, size: u32, attributes: u8, name: &str) -> Vec<u8> {
        let mut e =
            [&[0; 2][..], &right.to_le_bytes(), &block.to_le_bytes(), &size.to_le_bytes(), &[attributes, name.len() as u8]].concat();
        e.extend(name.as_bytes());
        e.resize(e.len().next_multiple_of(4), 0xFF);
        e
    }

    #[test]
    fn files_are_found_in_folders() {
        let file = entry(0, 35, 5, 0x80, "Song.wma");
        let root = [entry(6, 0, 0, 0x80, "a.txt"), vec![0xFF; 4], entry(0, 34, file.len() as u32, DIRECTORY, "Media")].concat();
        let mut image = vec![0; 64 * BLOCK];
        let mut put = |block: usize, data: &[u8]| image[block * BLOCK..][..data.len()].copy_from_slice(data);
        put(32, &[&MAGIC[..], &33u32.to_le_bytes(), &(root.len() as u32).to_le_bytes()].concat());
        put(33, &root);
        put(34, &file);
        put(35, b"notes");
        let path = std::env::temp_dir().join(format!("xe-machine-folders-{}.iso", std::process::id()));
        std::fs::write(&path, &image).unwrap();
        let mut v = Volume::open(&path).unwrap().unwrap();
        std::fs::remove_file(&path).unwrap();

        let all = v.entry("").unwrap().unwrap();
        let names: Vec<_> = v.list(all.place).unwrap().into_iter().map(|e| (e.is_folder(), e.name)).collect();
        assert_eq!(names, [(false, "a.txt".into()), (true, "Media".into())]);
        let song = v.entry("\\MEDIA\\song.wma").unwrap().unwrap();
        assert_eq!(v.read(song.place, 100).unwrap(), b"notes");
        assert_eq!(v.read_part(song.place[0], 2, 3).unwrap(), b"tes");
        assert_eq!(v.entry("a.txt\\song.wma").unwrap(), None);
        assert_eq!(v.find("media").unwrap(), None, "a folder is no file");
    }
}
