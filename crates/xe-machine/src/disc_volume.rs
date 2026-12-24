//! The file system in the game partition of a disc.

use crate::disc::BLOCK;
use std::fs::File;
use std::io::{Read, Result, Seek, SeekFrom};
use std::path::Path;

pub const MAGIC: &[u8; 20] = b"MICROSOFT*XBOX*MEDIA";
const VOLUME: u64 = 32 * BLOCK as u64;
/// Where the game partition starts: in an image of nothing else, on the three
/// generations of 360 discs, and on discs of the first Xbox.
const PARTITIONS: [u64; 5] = [0, 0xFD9_0000, 0x208_0000, 0x89D8_0000, 0x1830_0000];
const ORIGINAL_XBOX: u64 = 0x1830_0000;
const DIRECTORY: u8 = 0x10;
/// More entries than a folder of any game has.
const MOST_ENTRIES: usize = 65_536;

pub struct Volume {
    file: File,
    base: u64,
    root: [u32; 2],
}

fn le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

impl Volume {
    pub fn open(path: &Path) -> Result<Option<Volume>> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        for base in PARTITIONS.into_iter().filter(|b| b + VOLUME + BLOCK as u64 <= len) {
            let mut head = [0; 28];
            file.seek(SeekFrom::Start(base + VOLUME))?;
            file.read_exact(&mut head)?;
            if &head[..20] == MAGIC {
                return Ok(Some(Volume { file, base, root: [le(&head, 20), le(&head, 24)] }));
            }
        }
        Ok(None)
    }

    pub fn read(&mut self, [block, bytes]: [u32; 2], most: usize) -> Result<Vec<u8>> {
        let mut data = vec![0; (bytes as usize).min(most)];
        self.file.seek(SeekFrom::Start(self.base + block as u64 * BLOCK as u64))?;
        self.file.read_exact(&mut data)?;
        Ok(data)
    }

    /// Where a file in the root folder is, and its size.
    pub fn find(&mut self, name: &str) -> Result<Option<[u32; 2]>> {
        let folder = self.read(self.root, MOST_ENTRIES * 64)?;
        // The entries form a tree; a damaged one may lead in circles.
        let mut left = vec![0usize];
        for _ in 0..MOST_ENTRIES {
            let Some(at) = left.pop() else { break };
            let Some(e) = folder.get(at..at + 14) else { continue };
            let branch = |at: usize| u16::from_le_bytes([e[at], e[at + 1]]);
            if branch(0) == 0xFFFF {
                continue;
            }
            let found = folder.get(at + 14..at + 14 + e[13] as usize).is_some_and(|n| n.eq_ignore_ascii_case(name.as_bytes()));
            if found && e[12] & DIRECTORY == 0 {
                return Ok(Some([le(e, 4), le(e, 8)]));
            }
            left.extend([branch(0), branch(2)].into_iter().filter(|&b| b != 0).map(|b| b as usize * 4));
        }
        Ok(None)
    }

    /// The block of the image the partition starts at.
    pub fn start(&self) -> u32 {
        (self.base / BLOCK as u64) as u32
    }

    pub fn original_xbox(&self) -> bool {
        self.base == ORIGINAL_XBOX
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
